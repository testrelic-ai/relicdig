// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Bitbucket Cloud, with API tokens (app passwords are gone) and repository
//! or workspace access tokens.
//!
//! - REST: an API token goes with the Atlassian account email as Basic auth,
//!   or alone as `Bearer`; an access token always as `Bearer`.
//! - Git over HTTPS: an API token with the static username
//!   `x-bitbucket-api-token-auth`; an access token with `x-token-auth`
//!   (Atlassian's "Using API tokens" page, checked 2026-12-14).

use async_trait::async_trait;
use reqwest::RequestBuilder;
use reqwest::header::AUTHORIZATION;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::http::Http;
use crate::{
    Account, CommitSha, Credential, Endpoints, Error, Options, PrRef, Prompt, Provider,
    ProviderKind, RepoRef, RepoScope, Result, enc, enc_path, looks_like_sha,
};

/// Git username for Bitbucket API tokens.
pub const API_TOKEN_GIT_USER: &str = "x-bitbucket-api-token-auth";
/// Git username for repository, project and workspace access tokens.
pub const ACCESS_TOKEN_GIT_USER: &str = "x-token-auth";

pub struct Bitbucket {
    http: Http,
    ep: Endpoints,
}

#[derive(Deserialize)]
struct Page<T> {
    #[serde(default = "Vec::new")]
    values: Vec<T>,
    #[serde(default)]
    next: Option<String>,
}

#[derive(Deserialize)]
struct User {
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    nickname: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
}

#[derive(Deserialize)]
struct Repo {
    full_name: String,
    #[serde(default)]
    is_private: Option<bool>,
    #[serde(default)]
    mainbranch: Option<Value>,
}

#[derive(Deserialize)]
struct Target {
    hash: String,
}

#[derive(Deserialize)]
struct RefObj {
    target: Target,
}

#[derive(Deserialize)]
struct Commit {
    hash: String,
}

#[derive(Deserialize)]
struct Comment {
    id: u64,
    #[serde(default)]
    content: Option<Value>,
    #[serde(default)]
    deleted: bool,
    #[serde(default)]
    links: Option<Value>,
}

/// Whether a token is an Atlassian API token (they start with `ATATT`).
fn is_api_token(cred: &Credential) -> bool {
    cred.username.is_some() || cred.token.expose_secret().starts_with("ATATT")
}

impl Bitbucket {
    pub fn new(ep: Endpoints, _opts: Options) -> Result<Bitbucket> {
        Ok(Bitbucket {
            http: Http::new(ProviderKind::Bitbucket, &ep.host)?,
            ep,
        })
    }

    fn api(&self, rb: RequestBuilder, cred: &Credential) -> RequestBuilder {
        let value = match &cred.username {
            Some(email) => crate::basic(email, cred.token.expose_secret()),
            None => crate::bearer(&cred.token),
        };
        rb.header(AUTHORIZATION, value.expose_secret())
    }

    async fn pages<T: DeserializeOwned>(
        &self,
        cred: &Credential,
        first: String,
        what: &str,
    ) -> Result<Vec<T>> {
        let mut out = Vec::new();
        let mut url = Some(first);
        while let Some(u) = url.take() {
            let page: Page<T> = self
                .http
                .json(self.api(self.http.client.get(&u), cred), what)
                .await?;
            out.extend(page.values);
            url = page.next;
        }
        Ok(out)
    }

    async fn workspace_repos(&self, cred: &Credential, ws: &str) -> Result<Vec<RepoRef>> {
        let repos: Vec<Repo> = self
            .pages(
                cred,
                format!(
                    "{}/repositories/{}?role=member&pagelen=100",
                    self.ep.api,
                    enc(ws)
                ),
                &format!("workspace `{ws}`"),
            )
            .await?;
        Ok(repos
            .into_iter()
            .map(|r| RepoRef {
                full_name: r.full_name,
                default_branch: r
                    .mainbranch
                    .as_ref()
                    .and_then(|m| m.get("name"))
                    .and_then(Value::as_str)
                    .map(String::from),
                private: r.is_private,
            })
            .collect())
    }

    async fn target(&self, cred: &Credential, url: String, what: &str) -> Result<String> {
        let r: RefObj = self
            .http
            .json(self.api(self.http.client.get(url), cred), what)
            .await?;
        Ok(r.target.hash)
    }
}

#[async_trait]
impl Provider for Bitbucket {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Bitbucket
    }

    fn endpoints(&self) -> &Endpoints {
        &self.ep
    }

    async fn login_device(&self, _client_id: &str, _prompt: Prompt<'_>) -> Result<Credential> {
        Err(Error::Unsupported(
            "Bitbucket Cloud has no device login; create an API token and run `relicdig auth login bitbucket --with-token`".into(),
        ))
    }

    async fn refresh(&self, _cred: &Credential) -> Result<Credential> {
        Err(Error::Unauthorized {
            kind: ProviderKind::Bitbucket,
            host: self.ep.host.clone(),
            detail: " (the token expired; Bitbucket tokens cannot be refreshed)".into(),
        })
    }

    async fn whoami(&self, cred: &Credential) -> Result<Account> {
        let u: User = self
            .http
            .json(
                self.api(self.http.client.get(format!("{}/user", self.ep.api)), cred),
                "the signed-in user",
            )
            .await?;
        let login = u
            .username
            .or(u.nickname)
            .or(u.account_id)
            .unwrap_or_else(|| "unknown".into());
        Ok(Account {
            login,
            name: u.display_name,
            scopes: None,
        })
    }

    async fn list_repos(&self, cred: &Credential, scope: &RepoScope) -> Result<Vec<RepoRef>> {
        match scope {
            RepoScope::Org(ws) => self.workspace_repos(cred, ws).await,
            RepoScope::Mine => {
                // The cross-workspace repository list was retired in 2026:
                // list the user's workspaces, then each one's repositories.
                let workspaces: Vec<Value> = self
                    .pages(
                        cred,
                        format!("{}/user/workspaces?pagelen=100", self.ep.api),
                        "your workspaces",
                    )
                    .await?;
                let mut out = Vec::new();
                for w in workspaces {
                    let slug = w
                        .pointer("/workspace/slug")
                        .or_else(|| w.get("slug"))
                        .and_then(Value::as_str);
                    if let Some(slug) = slug {
                        out.extend(self.workspace_repos(cred, slug).await?);
                    }
                }
                Ok(out)
            }
        }
    }

    async fn resolve_ref(&self, cred: &Credential, repo: &str, r#ref: &str) -> Result<CommitSha> {
        let what = format!("ref `{ref}` in {repo}");
        let base = format!("{}/repositories/{}", self.ep.api, enc_path(repo));
        let not_found = || Error::NotFound {
            what: what.clone(),
            host: self.ep.host.clone(),
        };
        let commit_url = format!("{base}/commit/{}", enc(r#ref));
        let by_commit = || async {
            self.http
                .json::<Commit>(self.api(self.http.client.get(&commit_url), cred), &what)
                .await
                .map(|c| c.hash)
        };
        let mut hash = None;
        if looks_like_sha(r#ref) {
            match by_commit().await {
                Ok(h) => hash = Some(h),
                Err(Error::NotFound { .. }) => {}
                Err(e) => return Err(e),
            }
        }
        if hash.is_none() {
            for kind in ["branches", "tags"] {
                match self
                    .target(cred, format!("{base}/refs/{kind}/{}", enc(r#ref)), &what)
                    .await
                {
                    Ok(h) => {
                        hash = Some(h);
                        break;
                    }
                    Err(Error::NotFound { .. }) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        let hash = hash.ok_or_else(not_found)?;
        CommitSha::parse(&hash).ok_or_else(|| self.http.decode(&what, "not a commit SHA"))
    }

    fn git_auth_header(&self, cred: &Credential) -> SecretString {
        let user = if is_api_token(cred) {
            API_TOKEN_GIT_USER
        } else {
            ACCESS_TOKEN_GIT_USER
        };
        crate::basic(user, cred.token.expose_secret())
    }

    fn clone_url(&self, repo: &str) -> String {
        format!("{}/{}.git", self.ep.web, repo)
    }

    async fn upsert_pr_comment(
        &self,
        cred: &Credential,
        pr: &PrRef,
        marker: &str,
        body: &str,
    ) -> Result<String> {
        let body = crate::with_marker(marker, body);
        let base = format!(
            "{}/repositories/{}/pullrequests/{}/comments",
            self.ep.api,
            enc_path(&pr.repo),
            pr.number
        );
        let what = format!("pull request #{} in {}", pr.number, pr.repo);
        let comments: Vec<Comment> = self
            .pages(cred, format!("{base}?pagelen=100"), &what)
            .await?;
        let raw = |c: &Comment| {
            c.content
                .as_ref()
                .and_then(|v| v.get("raw"))
                .and_then(Value::as_str)
                .map(String::from)
        };
        let existing = comments
            .iter()
            .find(|c| !c.deleted && raw(c).is_some_and(|b| b.contains(marker)));
        let payload = json!({ "content": { "raw": body } });
        let c: Comment = match existing {
            Some(c) => {
                self.http
                    .json(
                        self.api(self.http.client.put(format!("{base}/{}", c.id)), cred)
                            .json(&payload),
                        "the summary comment",
                    )
                    .await?
            }
            None => {
                self.http
                    .json(
                        self.api(self.http.client.post(&base), cred).json(&payload),
                        &what,
                    )
                    .await?
            }
        };
        Ok(c.links
            .as_ref()
            .and_then(|l| l.pointer("/html/href"))
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| {
                format!(
                    "{}/{}/pull-requests/{}#comment-{}",
                    self.ep.web, pr.repo, pr.number, c.id
                )
            }))
    }
}
