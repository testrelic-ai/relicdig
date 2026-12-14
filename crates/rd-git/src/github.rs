// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! GitHub and GitHub Enterprise Server (`https://HOST/api/v3`).

use async_trait::async_trait;
use reqwest::RequestBuilder;
use reqwest::header::{ACCEPT, AUTHORIZATION};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::json;

use crate::http::{Http, next_link};
use crate::oauth::{self, DeviceFlow};
use crate::{
    Account, CommitSha, Credential, Endpoints, Error, Options, PrRef, Prompt, Provider,
    ProviderKind, RepoRef, RepoScope, Result, enc, enc_path,
};

pub struct GitHub {
    http: Http,
    ep: Endpoints,
    opts: Options,
}

#[derive(Deserialize)]
struct User {
    login: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
struct Repo {
    full_name: String,
    #[serde(default)]
    default_branch: Option<String>,
    #[serde(default)]
    private: Option<bool>,
}

#[derive(Deserialize)]
struct Comment {
    id: u64,
    #[serde(default)]
    body: Option<String>,
    html_url: String,
}

impl GitHub {
    pub fn new(ep: Endpoints, opts: Options) -> Result<GitHub> {
        Ok(GitHub {
            http: Http::new(ProviderKind::Github, &ep.host)?,
            ep,
            opts,
        })
    }

    fn api(&self, rb: RequestBuilder, cred: &Credential) -> RequestBuilder {
        self.api_as(rb, cred, "application/vnd.github+json")
    }

    fn api_as(&self, rb: RequestBuilder, cred: &Credential, accept: &str) -> RequestBuilder {
        rb.header(AUTHORIZATION, crate::bearer(&cred.token).expose_secret())
            .header(ACCEPT, accept)
            .header("X-GitHub-Api-Version", "2022-11-28")
    }

    fn token_url(&self) -> String {
        format!("{}/login/oauth/access_token", self.ep.web)
    }

    /// Every page of a list, following `Link: rel="next"`.
    async fn pages<T: serde::de::DeserializeOwned>(
        &self,
        cred: &Credential,
        first: String,
        what: &str,
    ) -> Result<Vec<T>> {
        let mut out = Vec::new();
        let mut url = Some(first);
        while let Some(u) = url.take() {
            let (page, headers): (Vec<T>, _) = self
                .http
                .json_h(self.api(self.http.client.get(&u), cred), what)
                .await?;
            out.extend(page);
            url = next_link(&headers);
        }
        Ok(out)
    }
}

#[async_trait]
impl Provider for GitHub {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Github
    }

    fn endpoints(&self) -> &Endpoints {
        &self.ep
    }

    async fn login_device(&self, client_id: &str, prompt: Prompt<'_>) -> Result<Credential> {
        let tr = oauth::device_flow(
            DeviceFlow {
                http: &self.http,
                start_url: format!("{}/login/device/code", self.ep.web),
                token_url: self.token_url(),
                // A GitHub App ignores `scope`; an OAuth app needs `repo`.
                start_form: vec![("client_id", client_id.into()), ("scope", "repo".into())],
                poll_form: vec![("client_id", client_id.into())],
                unit: self.opts.poll_unit,
            },
            prompt,
        )
        .await?;
        tr.into_credential(ProviderKind::Github, &self.ep.host, client_id)
            .ok_or_else(|| Error::Login("GitHub returned no access token".into()))
    }

    async fn refresh(&self, cred: &Credential) -> Result<Credential> {
        let (Some(rt), Some(client_id)) = (&cred.refresh_token, &cred.client_id) else {
            return Err(Error::Unauthorized {
                kind: ProviderKind::Github,
                host: self.ep.host.clone(),
                detail: " (the token expired and cannot be refreshed)".into(),
            });
        };
        // A token from the device flow refreshes without a client secret.
        let tr = oauth::refresh(
            &self.http,
            &self.token_url(),
            &[
                ("client_id", client_id.clone()),
                ("grant_type", "refresh_token".into()),
                ("refresh_token", rt.expose_secret().to_string()),
            ],
        )
        .await?;
        let mut new = tr
            .into_credential(ProviderKind::Github, &self.ep.host, client_id)
            .ok_or_else(|| Error::Login("GitHub returned no access token".into()))?;
        new.login = cred.login.clone();
        new.origin = cred.origin.clone();
        if new.scopes.is_empty() {
            new.scopes = cred.scopes.clone();
        }
        Ok(new)
    }

    async fn whoami(&self, cred: &Credential) -> Result<Account> {
        let (u, headers): (User, _) = self
            .http
            .json_h(
                self.api(self.http.client.get(format!("{}/user", self.ep.api)), cred),
                "the signed-in user",
            )
            .await?;
        let scopes = headers
            .get("x-oauth-scopes")
            .and_then(|v| v.to_str().ok())
            .map(|s| {
                s.split(',')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(String::from)
                    .collect()
            });
        Ok(Account {
            login: u.login,
            name: u.name,
            scopes,
        })
    }

    async fn list_repos(&self, cred: &Credential, scope: &RepoScope) -> Result<Vec<RepoRef>> {
        let (url, what) = match scope {
            RepoScope::Mine => (
                format!(
                    "{}/user/repos?per_page=100&sort=full_name&direction=asc",
                    self.ep.api
                ),
                "your repositories".to_string(),
            ),
            RepoScope::Org(o) => (
                format!("{}/orgs/{}/repos?per_page=100", self.ep.api, enc(o)),
                format!("organisation `{o}`"),
            ),
        };
        let repos: Vec<Repo> = self.pages(cred, url, &what).await?;
        Ok(repos
            .into_iter()
            .map(|r| RepoRef {
                full_name: r.full_name,
                default_branch: r.default_branch,
                private: r.private,
            })
            .collect())
    }

    async fn resolve_ref(&self, cred: &Credential, repo: &str, r#ref: &str) -> Result<CommitSha> {
        // One call resolves a branch, a tag (peeled) or a full or short SHA.
        // The rest of the path is the ref, so slashes in it stay as they are.
        let url = format!(
            "{}/repos/{}/commits/{}",
            self.ep.api,
            enc_path(repo),
            enc_path(r#ref)
        );
        let what = format!("ref `{ref}` in {repo}");
        let resp = self
            .http
            .send(
                self.api_as(
                    self.http.client.get(url),
                    cred,
                    "application/vnd.github.sha",
                ),
                &what,
            )
            .await
            .map_err(|e| match e {
                // "No commit found for SHA"
                Error::Status { status: 422, .. } => Error::NotFound {
                    what: what.clone(),
                    host: self.ep.host.clone(),
                },
                e => e,
            })?;
        let text = resp.text().await.unwrap_or_default();
        CommitSha::parse(&text).ok_or_else(|| self.http.decode(&what, "not a commit SHA"))
    }

    fn git_auth_header(&self, cred: &Credential) -> SecretString {
        crate::basic("x-access-token", cred.token.expose_secret())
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
        let base = format!("{}/repos/{}", self.ep.api, enc_path(&pr.repo));
        let comments: Vec<Comment> = self
            .pages(
                cred,
                format!("{base}/issues/{}/comments?per_page=100", pr.number),
                &format!("pull request #{} in {}", pr.number, pr.repo),
            )
            .await?;
        let existing = comments
            .iter()
            .find(|c| c.body.as_deref().is_some_and(|b| b.contains(marker)));
        let c: Comment = match existing {
            Some(c) => {
                self.http
                    .json(
                        self.api(
                            self.http
                                .client
                                .patch(format!("{base}/issues/comments/{}", c.id)),
                            cred,
                        )
                        .json(&json!({ "body": body })),
                        "the summary comment",
                    )
                    .await?
            }
            None => {
                self.http
                    .json(
                        self.api(
                            self.http
                                .client
                                .post(format!("{base}/issues/{}/comments", pr.number)),
                            cred,
                        )
                        .json(&json!({ "body": body })),
                        &format!("pull request #{} in {}", pr.number, pr.repo),
                    )
                    .await?
            }
        };
        Ok(c.html_url)
    }
}
