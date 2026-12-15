// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! GitLab.com and self-managed GitLab (`https://HOST/api/v4`).

use async_trait::async_trait;
use reqwest::RequestBuilder;
use reqwest::header::{AUTHORIZATION, HeaderMap};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::json;

use crate::http::{Http, next_link};
use crate::oauth::{self, DeviceFlow, Pkce};
use crate::{
    Account, CommitSha, Credential, Endpoints, Error, Options, PrRef, Prompt, Provider,
    ProviderKind, RepoRef, RepoScope, Result, TokenType, enc,
};

/// The PKCE fallback's loopback port: the OAuth application must list
/// `http://127.0.0.1:38765/callback` as a redirect URI.
pub const PKCE_PORT: u16 = 38765;

/// Scopes RelicDig asks for: read code, and write merge request notes.
pub const SCOPES: &str = "api read_repository";

pub struct GitLab {
    http: Http,
    ep: Endpoints,
    opts: Options,
}

#[derive(Deserialize)]
struct User {
    username: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
struct TokenSelf {
    #[serde(default)]
    scopes: Vec<String>,
}

#[derive(Deserialize)]
struct Project {
    path_with_namespace: String,
    #[serde(default)]
    default_branch: Option<String>,
    #[serde(default)]
    visibility: Option<String>,
}

#[derive(Deserialize)]
struct Commit {
    id: String,
}

#[derive(Deserialize)]
struct Note {
    id: u64,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    system: bool,
}

/// The next page: `Link: rel="next"`, else `X-Next-Page` on `url`.
fn next_page(headers: &HeaderMap, url: &str) -> Option<String> {
    if let Some(n) = next_link(headers) {
        return Some(n);
    }
    let page = headers.get("x-next-page")?.to_str().ok()?.trim();
    if page.is_empty() {
        return None;
    }
    let mut u = url::Url::parse(url).ok()?;
    let pairs: Vec<(String, String)> = u
        .query_pairs()
        .filter(|(k, _)| k != "page")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    u.query_pairs_mut()
        .clear()
        .extend_pairs(pairs)
        .append_pair("page", page);
    Some(u.to_string())
}

impl GitLab {
    pub fn new(ep: Endpoints, opts: Options) -> Result<GitLab> {
        Ok(GitLab {
            http: Http::new(ProviderKind::Gitlab, &ep.host)?,
            ep,
            opts,
        })
    }

    fn api(&self, rb: RequestBuilder, cred: &Credential) -> RequestBuilder {
        if cred.token_type == TokenType::CiJob {
            rb.header("JOB-TOKEN", cred.token.expose_secret())
        } else {
            rb.header(AUTHORIZATION, crate::bearer(&cred.token).expose_secret())
        }
    }

    fn project(&self, repo: &str) -> String {
        format!("{}/projects/{}", self.ep.api, enc(repo))
    }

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
            url = next_page(&headers, &u);
        }
        Ok(out)
    }
}

#[async_trait]
impl Provider for GitLab {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gitlab
    }

    fn endpoints(&self) -> &Endpoints {
        &self.ep
    }

    async fn login_device(&self, client_id: &str, prompt: Prompt<'_>) -> Result<Credential> {
        let token_url = format!("{}/oauth/token", self.ep.web);
        let device = oauth::device_flow(
            DeviceFlow {
                http: &self.http,
                start_url: format!("{}/oauth/authorize_device", self.ep.web),
                token_url: token_url.clone(),
                start_form: vec![("client_id", client_id.into()), ("scope", SCOPES.into())],
                poll_form: vec![("client_id", client_id.into())],
                unit: self.opts.poll_unit,
            },
            prompt,
        )
        .await;
        let tr = match device {
            Ok(tr) => tr,
            // GitLab before 17.3 (or with the device grant switched off) has
            // no device endpoint: fall back to a browser on this machine.
            Err(Error::NotFound { .. }) | Err(Error::Status { status: 405, .. }) => {
                tracing::info!("no device login on this GitLab; using the browser (PKCE) instead");
                oauth::pkce(
                    Pkce {
                        http: &self.http,
                        authorize_url: format!("{}/oauth/authorize", self.ep.web),
                        token_url,
                        client_id: client_id.into(),
                        scope: SCOPES.into(),
                        port: self.opts.pkce_port,
                        timeout: self.opts.pkce_timeout,
                    },
                    prompt,
                )
                .await?
            }
            Err(e) => return Err(e),
        };
        tr.into_credential(ProviderKind::Gitlab, &self.ep.host, client_id)
            .ok_or_else(|| Error::Login("GitLab returned no access token".into()))
    }

    async fn refresh(&self, cred: &Credential) -> Result<Credential> {
        let (Some(rt), Some(client_id)) = (&cred.refresh_token, &cred.client_id) else {
            return Err(Error::Unauthorized {
                kind: ProviderKind::Gitlab,
                host: self.ep.host.clone(),
                detail: " (the token expired and cannot be refreshed)".into(),
            });
        };
        let tr = oauth::refresh(
            &self.http,
            &format!("{}/oauth/token", self.ep.web),
            &[
                ("client_id", client_id.clone()),
                ("grant_type", "refresh_token".into()),
                ("refresh_token", rt.expose_secret().to_string()),
            ],
        )
        .await?;
        let mut new = tr
            .into_credential(ProviderKind::Gitlab, &self.ep.host, client_id)
            .ok_or_else(|| Error::Login("GitLab returned no access token".into()))?;
        new.login = cred.login.clone();
        new.origin = cred.origin.clone();
        if new.scopes.is_empty() {
            new.scopes = cred.scopes.clone();
        }
        Ok(new)
    }

    async fn whoami(&self, cred: &Credential) -> Result<Account> {
        let u: User = self
            .http
            .json(
                self.api(self.http.client.get(format!("{}/user", self.ep.api)), cred),
                "the signed-in user",
            )
            .await?;
        // Access tokens can say their own scopes; OAuth tokens got theirs at login.
        let scopes = if cred.token_type == TokenType::Pat {
            self.http
                .json::<TokenSelf>(
                    self.api(
                        self.http
                            .client
                            .get(format!("{}/personal_access_tokens/self", self.ep.api)),
                        cred,
                    ),
                    "the token's own details",
                )
                .await
                .ok()
                .map(|t| t.scopes)
        } else {
            None
        };
        Ok(Account {
            login: u.username,
            name: u.name,
            scopes,
        })
    }

    async fn list_repos(&self, cred: &Credential, scope: &RepoScope) -> Result<Vec<RepoRef>> {
        let (url, what) = match scope {
            RepoScope::Mine => (
                format!(
                    "{}/projects?membership=true&simple=true&per_page=100&order_by=path&sort=asc",
                    self.ep.api
                ),
                "your projects".to_string(),
            ),
            RepoScope::Org(g) => (
                format!(
                    "{}/groups/{}/projects?include_subgroups=true&simple=true&per_page=100",
                    self.ep.api,
                    enc(g)
                ),
                format!("group `{g}`"),
            ),
        };
        let projects: Vec<Project> = self.pages(cred, url, &what).await?;
        Ok(projects
            .into_iter()
            .map(|p| RepoRef {
                full_name: p.path_with_namespace,
                default_branch: p.default_branch,
                private: p.visibility.map(|v| v != "public"),
            })
            .collect())
    }

    async fn resolve_ref(&self, cred: &Credential, repo: &str, r#ref: &str) -> Result<CommitSha> {
        let what = format!("ref `{ref}` in {repo}");
        let c: Commit = self
            .http
            .json(
                self.api(
                    self.http.client.get(format!(
                        "{}/repository/commits/{}",
                        self.project(repo),
                        enc(r#ref)
                    )),
                    cred,
                ),
                &what,
            )
            .await?;
        CommitSha::parse(&c.id).ok_or_else(|| self.http.decode(&what, "not a commit SHA"))
    }

    fn git_auth_header(&self, cred: &Credential) -> SecretString {
        let user = if cred.token_type == TokenType::CiJob {
            "gitlab-ci-token"
        } else {
            "oauth2"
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
            "{}/merge_requests/{}/notes",
            self.project(&pr.repo),
            pr.number
        );
        let what = format!("merge request !{} in {}", pr.number, pr.repo);
        let notes: Vec<Note> = self
            .pages(cred, format!("{base}?per_page=100&sort=asc"), &what)
            .await?;
        let existing = notes
            .iter()
            .find(|n| !n.system && n.body.as_deref().is_some_and(|b| b.contains(marker)));
        let n: Note = match existing {
            Some(n) => {
                self.http
                    .json(
                        self.api(self.http.client.put(format!("{base}/{}", n.id)), cred)
                            .json(&json!({ "body": body })),
                        "the summary note",
                    )
                    .await?
            }
            None => {
                self.http
                    .json(
                        self.api(self.http.client.post(&base), cred)
                            .json(&json!({ "body": body })),
                        &what,
                    )
                    .await?
            }
        };
        Ok(format!(
            "{}/{}/-/merge_requests/{}#note_{}",
            self.ep.web, pr.repo, pr.number, n.id
        ))
    }
}
