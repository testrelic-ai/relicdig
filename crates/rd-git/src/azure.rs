// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Azure DevOps Services. Interactive login is Microsoft Entra ID's device
//! code flow (Azure DevOps OAuth takes no new apps and is being retired);
//! personal Microsoft accounts use a personal access token instead.
//!
//! Entra tokens and pipeline tokens go as `Bearer`; a PAT as Basic with an
//! empty user name.

use async_trait::async_trait;
use reqwest::RequestBuilder;
use reqwest::header::{AUTHORIZATION, HeaderMap};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::http::Http;
use crate::oauth::{self, DeviceFlow};
use crate::{
    Account, CommitSha, Credential, Endpoints, Error, Options, PrRef, Prompt, Provider,
    ProviderKind, RepoRef, RepoScope, Result, TokenType, enc, looks_like_sha,
};

/// Azure DevOps' resource ID in Microsoft Entra ID.
pub const RESOURCE: &str = "499b84ac-1321-427f-aa17-267ca6975798";
const API_VERSION: &str = "api-version=7.1";

fn scope() -> String {
    format!("{RESOURCE}/.default offline_access")
}

pub struct Azure {
    http: Http,
    ep: Endpoints,
    opts: Options,
}

#[derive(Deserialize)]
struct List<T> {
    #[serde(default = "Vec::new")]
    value: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    email_address: Option<String>,
    #[serde(default)]
    public_alias: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrgAccount {
    account_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectRef {
    name: String,
    #[serde(default)]
    visibility: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repo {
    name: String,
    project: ProjectRef,
    #[serde(default)]
    default_branch: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GitRef {
    name: String,
    object_id: String,
    #[serde(default)]
    peeled_object_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    commit_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadComment {
    id: u64,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    is_deleted: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Thread {
    id: u64,
    #[serde(default)]
    comments: Vec<ThreadComment>,
    #[serde(default)]
    is_deleted: bool,
}

/// `org/project/repo`, split.
fn split3(repo: &str) -> Result<(&str, &str, &str)> {
    let mut parts = repo.splitn(3, '/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(o), Some(p), Some(r)) if !o.is_empty() && !p.is_empty() && !r.is_empty() => {
            Ok((o, p, r))
        }
        _ => Err(Error::Usage(format!(
            "`{repo}` is not an Azure DevOps repository; write it as `org/project/repo`"
        ))),
    }
}

/// An Entra access token is a JWT; a PAT is not.
pub fn is_jwt(token: &str) -> bool {
    token.starts_with("eyJ") && token.matches('.').count() == 2
}

fn continuation(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-ms-continuationtoken")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(String::from)
}

impl Azure {
    pub fn new(ep: Endpoints, opts: Options) -> Result<Azure> {
        Ok(Azure {
            http: Http::new(ProviderKind::Azure, &ep.host)?,
            ep,
            opts,
        })
    }

    fn auth(cred: &Credential) -> SecretString {
        if cred.token_type == TokenType::Pat {
            crate::basic("", cred.token.expose_secret())
        } else {
            crate::bearer(&cred.token)
        }
    }

    fn api(&self, rb: RequestBuilder, cred: &Credential) -> RequestBuilder {
        rb.header(AUTHORIZATION, Self::auth(cred).expose_secret())
    }

    fn repo_base(&self, repo: &str) -> Result<String> {
        let (o, p, r) = split3(repo)?;
        Ok(format!(
            "{}/{}/{}/_apis/git/repositories/{}",
            self.ep.api,
            enc(o),
            enc(p),
            enc(r)
        ))
    }

    /// Every page of a `{ value: [...] }` list, following continuation tokens.
    async fn pages<T: DeserializeOwned>(
        &self,
        cred: &Credential,
        first: &str,
        what: &str,
    ) -> Result<Vec<T>> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let url = match &token {
                Some(t) => format!("{first}&continuationToken={}", enc(t)),
                None => first.to_string(),
            };
            let (page, headers): (List<T>, _) = self
                .http
                .json_h(self.api(self.http.client.get(url), cred), what)
                .await?;
            out.extend(page.value);
            token = continuation(&headers);
            if token.is_none() {
                return Ok(out);
            }
        }
    }

    async fn profile(&self, cred: &Credential) -> Result<Profile> {
        self.http
            .json(
                self.api(
                    self.http.client.get(format!(
                        "{}/_apis/profile/profiles/me?{API_VERSION}",
                        self.ep.profile
                    )),
                    cred,
                ),
                "your Azure DevOps profile",
            )
            .await
    }

    async fn org_repos(&self, cred: &Credential, org: &str) -> Result<Vec<RepoRef>> {
        let repos: Vec<Repo> = self
            .pages(
                cred,
                &format!(
                    "{}/{}/_apis/git/repositories?{API_VERSION}",
                    self.ep.api,
                    enc(org)
                ),
                &format!("organization `{org}`"),
            )
            .await?;
        Ok(repos
            .into_iter()
            .map(|r| RepoRef {
                full_name: format!("{org}/{}/{}", r.project.name, r.name),
                default_branch: r
                    .default_branch
                    .map(|b| b.trim_start_matches("refs/heads/").to_string()),
                private: r.project.visibility.map(|v| v != "public"),
            })
            .collect())
    }

    async fn find_ref(&self, cred: &Credential, base: &str, full: &str) -> Result<Option<String>> {
        let filter = full.trim_start_matches("refs/");
        let refs: Vec<GitRef> = self
            .pages(
                cred,
                &format!(
                    "{base}/refs?filter={}&peelTags=true&{API_VERSION}",
                    enc(filter)
                ),
                &format!("ref `{filter}`"),
            )
            .await?;
        // `filter` is a prefix match: take only the exact name.
        Ok(refs
            .into_iter()
            .find(|r| r.name == full)
            .map(|r| r.peeled_object_id.unwrap_or(r.object_id)))
    }
}

#[async_trait]
impl Provider for Azure {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Azure
    }

    fn endpoints(&self) -> &Endpoints {
        &self.ep
    }

    async fn login_device(&self, client_id: &str, prompt: Prompt<'_>) -> Result<Credential> {
        let tr = oauth::device_flow(
            DeviceFlow {
                http: &self.http,
                start_url: format!("{}/oauth2/v2.0/devicecode", self.ep.login),
                token_url: format!("{}/oauth2/v2.0/token", self.ep.login),
                start_form: vec![("client_id", client_id.into()), ("scope", scope())],
                poll_form: vec![("client_id", client_id.into())],
                unit: self.opts.poll_unit,
            },
            prompt,
        )
        .await?;
        tr.into_credential(ProviderKind::Azure, &self.ep.host, client_id)
            .ok_or_else(|| Error::Login("Microsoft Entra ID returned no access token".into()))
    }

    async fn refresh(&self, cred: &Credential) -> Result<Credential> {
        let (Some(rt), Some(client_id)) = (&cred.refresh_token, &cred.client_id) else {
            return Err(Error::Unauthorized {
                kind: ProviderKind::Azure,
                host: self.ep.host.clone(),
                detail: " (the token expired and cannot be refreshed)".into(),
            });
        };
        let tr = oauth::refresh(
            &self.http,
            &format!("{}/oauth2/v2.0/token", self.ep.login),
            &[
                ("client_id", client_id.clone()),
                ("grant_type", "refresh_token".into()),
                ("refresh_token", rt.expose_secret().to_string()),
                ("scope", scope()),
            ],
        )
        .await?;
        let mut new = tr
            .into_credential(ProviderKind::Azure, &self.ep.host, client_id)
            .ok_or_else(|| Error::Login("Microsoft Entra ID returned no access token".into()))?;
        new.login = cred.login.clone();
        new.origin = cred.origin.clone();
        if new.refresh_token.is_none() {
            new.refresh_token = cred.refresh_token.clone();
        }
        if new.scopes.is_empty() {
            new.scopes = cred.scopes.clone();
        }
        Ok(new)
    }

    async fn whoami(&self, cred: &Credential) -> Result<Account> {
        let p = self.profile(cred).await?;
        let login = p
            .email_address
            .or(p.public_alias)
            .or(p.id)
            .unwrap_or_else(|| "unknown".into());
        Ok(Account {
            login,
            name: p.display_name,
            scopes: None,
        })
    }

    async fn list_repos(&self, cred: &Credential, scope: &RepoScope) -> Result<Vec<RepoRef>> {
        match scope {
            RepoScope::Org(org) => self.org_repos(cred, org).await,
            RepoScope::Mine => {
                let me = self.profile(cred).await?;
                let id = me.id.ok_or_else(|| {
                    self.http
                        .decode("your Azure DevOps profile", "no member id")
                })?;
                let orgs: Vec<OrgAccount> = self
                    .pages(
                        cred,
                        &format!(
                            "{}/_apis/accounts?memberId={}&{API_VERSION}",
                            self.ep.profile,
                            enc(&id)
                        ),
                        "your organizations",
                    )
                    .await?;
                let mut out = Vec::new();
                for o in orgs {
                    out.extend(self.org_repos(cred, &o.account_name).await?);
                }
                Ok(out)
            }
        }
    }

    async fn resolve_ref(&self, cred: &Credential, repo: &str, r#ref: &str) -> Result<CommitSha> {
        let base = self.repo_base(repo)?;
        let what = format!("ref `{ref}` in {repo}");
        let not_found = || Error::NotFound {
            what: what.clone(),
            host: self.ep.host.clone(),
        };
        let mut hash = None;
        if r#ref.starts_with("refs/") {
            hash = self.find_ref(cred, &base, r#ref).await?;
        } else {
            for prefix in ["refs/heads/", "refs/tags/"] {
                if let Some(h) = self
                    .find_ref(cred, &base, &format!("{prefix}{ref}"))
                    .await?
                {
                    hash = Some(h);
                    break;
                }
            }
        }
        if hash.is_none() && looks_like_sha(r#ref) {
            match self
                .http
                .json::<Commit>(
                    self.api(
                        self.http
                            .client
                            .get(format!("{base}/commits/{}?{API_VERSION}", enc(r#ref))),
                        cred,
                    ),
                    &what,
                )
                .await
            {
                Ok(c) => hash = Some(c.commit_id),
                Err(Error::NotFound { .. }) => {}
                Err(e) => return Err(e),
            }
        }
        let hash = hash.ok_or_else(not_found)?;
        CommitSha::parse(&hash).ok_or_else(|| self.http.decode(&what, "not a commit SHA"))
    }

    fn git_auth_header(&self, cred: &Credential) -> SecretString {
        Self::auth(cred)
    }

    fn clone_url(&self, repo: &str) -> String {
        match split3(repo) {
            Ok((o, p, r)) => format!("{}/{}/{}/_git/{}", self.ep.web, enc(o), enc(p), enc(r)),
            Err(_) => format!("{}/{repo}", self.ep.web),
        }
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
            "{}/pullRequests/{}/threads",
            self.repo_base(&pr.repo)?,
            pr.number
        );
        let what = format!("pull request {} in {}", pr.number, pr.repo);
        let threads: Vec<Thread> = self
            .pages(cred, &format!("{base}?{API_VERSION}"), &what)
            .await?;
        let existing = threads.iter().find_map(|t| {
            if t.is_deleted {
                return None;
            }
            let first = t.comments.first()?;
            (!first.is_deleted && first.content.as_deref().is_some_and(|c| c.contains(marker)))
                .then_some((t.id, first.id))
        });
        let thread_id = match existing {
            Some((tid, cid)) => {
                self.http
                    .send(
                        self.api(
                            self.http
                                .client
                                .patch(format!("{base}/{tid}/comments/{cid}?{API_VERSION}")),
                            cred,
                        )
                        .json(&json!({ "content": body })),
                        "the summary comment",
                    )
                    .await?;
                tid
            }
            None => {
                // A closed thread: a summary is not a review comment anyone
                // has to resolve before the pull request can complete.
                let t: Thread = self
                    .http
                    .json(
                        self.api(self.http.client.post(format!("{base}?{API_VERSION}")), cred)
                            .json(&json!({
                                "comments": [{ "parentCommentId": 0, "content": body, "commentType": 1 }],
                                "status": "closed"
                            })),
                        &what,
                    )
                    .await?;
                t.id
            }
        };
        let (o, p, r) = split3(&pr.repo)?;
        Ok(format!(
            "{}/{}/{}/_git/{}/pullrequest/{}?discussionId={thread_id}",
            self.ep.web,
            enc(o),
            enc(p),
            enc(r),
            pr.number
        ))
    }
}
