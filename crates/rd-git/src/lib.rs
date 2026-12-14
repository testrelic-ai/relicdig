// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Cloud Git for RelicDig: provider clients (GitHub, GitLab, Bitbucket Cloud,
//! Azure DevOps), where credentials come from and where they are kept, and
//! the clone cache with its worktrees.
//!
//! Tokens are held as [`SecretString`] and never `Debug`-printed. They reach
//! `git` only through `GIT_CONFIG_*` environment variables (see [`cache`]),
//! never through argv, URLs or config files.

pub mod azure;
pub mod bitbucket;
pub mod cache;
pub mod creds;
mod error;
pub mod github;
pub mod gitlab;
mod http;
mod oauth;
pub mod paths;

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};

pub use error::{Error, Result, login_command};

/// The marker `publish` puts first in its pull-request comment.
pub const SUMMARY_MARKER: &str = "<!-- relicdig:summary -->";

/// A Git hosting service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    Github,
    Gitlab,
    Bitbucket,
    Azure,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 4] = [
        ProviderKind::Github,
        ProviderKind::Gitlab,
        ProviderKind::Bitbucket,
        ProviderKind::Azure,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::Github => "github",
            ProviderKind::Gitlab => "gitlab",
            ProviderKind::Bitbucket => "bitbucket",
            ProviderKind::Azure => "azure",
        }
    }

    pub fn parse(s: &str) -> Option<ProviderKind> {
        ProviderKind::ALL.into_iter().find(|p| p.as_str() == s)
    }

    pub fn display_name(self) -> &'static str {
        match self {
            ProviderKind::Github => "GitHub",
            ProviderKind::Gitlab => "GitLab",
            ProviderKind::Bitbucket => "Bitbucket",
            ProviderKind::Azure => "Azure DevOps",
        }
    }

    /// The cloud host, used when a source names no `host`.
    pub fn default_host(self) -> &'static str {
        match self {
            ProviderKind::Github => "github.com",
            ProviderKind::Gitlab => "gitlab.com",
            ProviderKind::Bitbucket => "bitbucket.org",
            ProviderKind::Azure => "dev.azure.com",
        }
    }

    /// `GITHUB` in `RELICDIG_GITHUB_TOKEN`.
    pub fn env_name(self) -> &'static str {
        match self {
            ProviderKind::Github => "GITHUB",
            ProviderKind::Gitlab => "GITLAB",
            ProviderKind::Bitbucket => "BITBUCKET",
            ProviderKind::Azure => "AZURE",
        }
    }

    /// Whether a `host` other than the cloud one is supported in v1.
    pub fn self_hosted(self) -> bool {
        matches!(self, ProviderKind::Github | ProviderKind::Gitlab)
    }
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where a provider lives. `web` serves Git and the OAuth pages; `api` the
/// REST API. Both are origins without a trailing slash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    /// The credential key, e.g. `github.com` or `gitlab.acme.io`.
    pub host: String,
    pub web: String,
    pub api: String,
    /// Azure only: the Microsoft Entra authority.
    pub login: String,
    /// Azure only: the profile and accounts service.
    pub profile: String,
}

fn origin(s: &str) -> String {
    s.trim_end_matches('/').to_string()
}

impl Endpoints {
    /// The public endpoints of `kind` at `host` (its cloud host when `None`).
    pub fn for_host(kind: ProviderKind, host: Option<&str>) -> Result<Endpoints> {
        let cloud = kind.default_host();
        let host = host
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .unwrap_or(cloud);
        if host.contains('/') || host.contains(char::is_whitespace) {
            return Err(Error::Usage(format!(
                "`{host}` is not a host name; write it as `git.example.com`"
            )));
        }
        let custom = host != cloud;
        if custom && !kind.self_hosted() {
            return Err(Error::Usage(format!(
                "self-hosted {} is not supported in v1; only GitHub Enterprise Server and self-managed GitLab take a host",
                kind.display_name()
            )));
        }
        let web = format!("https://{host}");
        let api = match (kind, custom) {
            (ProviderKind::Github, false) => "https://api.github.com".to_string(),
            (ProviderKind::Github, true) => format!("{web}/api/v3"),
            (ProviderKind::Gitlab, _) => format!("{web}/api/v4"),
            (ProviderKind::Bitbucket, _) => "https://api.bitbucket.org/2.0".to_string(),
            (ProviderKind::Azure, _) => web.clone(),
        };
        Ok(Endpoints {
            host: host.to_string(),
            web,
            api,
            login: "https://login.microsoftonline.com/organizations".into(),
            profile: "https://app.vssps.visualstudio.com".into(),
        })
    }

    /// Apply `RELICDIG_<P>_WEB_URL`, `_API_URL` (and, for Azure,
    /// `RELICDIG_AZURE_LOGIN_URL` and `RELICDIG_AZURE_PROFILE_URL`). These
    /// point a provider at a test server or an unusual GitHub Enterprise
    /// Server layout; the credential key stays `host`.
    pub fn with_overrides(
        mut self,
        kind: ProviderKind,
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Endpoints {
        let var = |what: &str| {
            lookup(&format!("RELICDIG_{}_{what}_URL", kind.env_name()))
                .filter(|v| !v.trim().is_empty())
                .map(|v| origin(v.trim()))
        };
        if let Some(v) = var("WEB") {
            self.web = v;
        }
        if let Some(v) = var("API") {
            self.api = v;
        }
        if kind == ProviderKind::Azure {
            if let Some(v) = var("LOGIN") {
                self.login = v;
            }
            if let Some(v) = var("PROFILE") {
                self.profile = v;
            }
        }
        self
    }

    /// Endpoints that all point at one test server, with each provider's
    /// usual API path (`/api/v4` for GitLab, `/2.0` for Bitbucket).
    pub fn test(kind: ProviderKind, base: &str) -> Endpoints {
        let base = origin(base);
        let api = match kind {
            ProviderKind::Gitlab => format!("{base}/api/v4"),
            ProviderKind::Bitbucket => format!("{base}/2.0"),
            _ => base.clone(),
        };
        Endpoints {
            host: kind.default_host().into(),
            web: base.clone(),
            api,
            login: format!("{base}/organizations"),
            profile: format!("{base}/vssps"),
        }
    }
}

/// How a token was issued, which decides the headers it is sent with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenType {
    /// From an OAuth login (device flow or PKCE): may expire and refresh.
    Oauth,
    /// A personal, project, group, repository or workspace access token.
    Pat,
    /// A CI job's token (`GITHUB_TOKEN`, `SYSTEM_ACCESSTOKEN`).
    Ci,
    /// GitLab's `CI_JOB_TOKEN`: clones, but cannot call the REST API.
    CiJob,
}

/// Where a credential came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// `RELICDIG_<PROVIDER>_TOKEN`
    Env(String),
    /// A CI variable such as `GITHUB_TOKEN`.
    Ci(String),
    Keychain,
    File,
    /// Just issued by a login, not stored yet.
    Login,
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Origin::Env(v) => write!(f, "{v}"),
            Origin::Ci(v) => write!(f, "{v} (CI)"),
            Origin::Keychain => f.write_str("OS keychain"),
            Origin::File => f.write_str("credentials file"),
            Origin::Login => f.write_str("login"),
        }
    }
}

/// A token for one provider host. `Debug` never shows a token.
#[derive(Debug, Clone)]
pub struct Credential {
    pub kind: ProviderKind,
    pub host: String,
    pub token: SecretString,
    pub refresh_token: Option<SecretString>,
    /// Unix seconds.
    pub expires_at: Option<i64>,
    pub token_type: TokenType,
    /// Bitbucket: the Atlassian account email that goes with an API token.
    pub username: Option<String>,
    pub login: Option<String>,
    pub scopes: Vec<String>,
    /// The OAuth app that issued the token, needed to refresh it.
    pub client_id: Option<String>,
    pub origin: Origin,
}

impl Credential {
    /// A token used as is (environment, CI, `--with-token`).
    pub fn from_token(
        kind: ProviderKind,
        host: &str,
        token: SecretString,
        token_type: TokenType,
        origin: Origin,
    ) -> Credential {
        Credential {
            kind,
            host: host.into(),
            token,
            refresh_token: None,
            expires_at: None,
            token_type,
            username: None,
            login: None,
            scopes: Vec::new(),
            client_id: None,
            origin,
        }
    }

    /// Expired, or expiring within a minute.
    pub fn needs_refresh(&self, now: i64) -> bool {
        self.expires_at.is_some_and(|e| e <= now + 60)
    }

    /// Whether the REST API takes this token (GitLab's job token does not).
    pub fn can_call_api(&self) -> bool {
        self.token_type != TokenType::CiJob
    }

    /// Every secret value this credential holds, for log redaction.
    pub fn secrets(&self) -> Vec<String> {
        let mut v = vec![self.token.expose_secret().to_string()];
        if let Some(r) = &self.refresh_token {
            v.push(r.expose_secret().to_string());
        }
        v
    }
}

/// Current Unix time in seconds.
pub fn now_unix() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// The user a credential belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Account {
    pub login: String,
    pub name: Option<String>,
    /// Scopes the provider reports for this token, when it reports them.
    pub scopes: Option<Vec<String>>,
}

/// Which repositories `list_repos` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoScope {
    /// Everything the credential can read.
    Mine,
    /// One organisation, group, workspace or Azure DevOps organisation.
    Org(String),
}

/// A repository: `owner/name` (GitLab: `group/sub/name`; Azure:
/// `org/project/repo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRef {
    pub full_name: String,
    pub default_branch: Option<String>,
    pub private: Option<bool>,
}

/// A full 40-character commit SHA.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CommitSha(pub String);

impl CommitSha {
    /// Accepts a full SHA (40 hex characters; 64 for SHA-256 repositories).
    pub fn parse(s: &str) -> Option<CommitSha> {
        let s = s.trim();
        ((s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| CommitSha(s.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The first 12 characters, as used in worktree names.
    pub fn short(&self) -> &str {
        &self.0[..12.min(self.0.len())]
    }
}

impl fmt::Display for CommitSha {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whether `s` could be an abbreviated or full commit SHA.
pub fn looks_like_sha(s: &str) -> bool {
    (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A pull or merge request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrRef {
    pub repo: String,
    pub number: u64,
}

/// What a login shows the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginPrompt {
    /// Device flow: open `uri` and enter `code`.
    Device {
        uri: String,
        code: String,
        /// A link with the code filled in, when the provider gives one.
        complete: Option<String>,
        expires_in: u64,
    },
    /// Authorization code with PKCE: open this URL in a browser on this machine.
    Browser { url: String },
}

/// Something that shows a login prompt to the user.
pub type Prompt<'a> = &'a (dyn Fn(&LoginPrompt) + Send + Sync);

/// One Git hosting service at one host.
///
/// Providers are built for a host (see [`Endpoints`]), so unlike the build
/// spec's sketch, `login_device` takes no host; it takes a prompt callback
/// so the CLI can show the code.
#[async_trait]
pub trait Provider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn endpoints(&self) -> &Endpoints;
    /// Log in interactively (OAuth device flow; GitLab falls back to
    /// authorization code with PKCE on a `127.0.0.1` redirect).
    async fn login_device(&self, client_id: &str, prompt: Prompt<'_>) -> Result<Credential>;
    /// Exchange the refresh token for a new access token.
    async fn refresh(&self, cred: &Credential) -> Result<Credential>;
    async fn whoami(&self, cred: &Credential) -> Result<Account>;
    async fn list_repos(&self, cred: &Credential, scope: &RepoScope) -> Result<Vec<RepoRef>>;
    /// Resolve a branch, tag or SHA to a full commit SHA.
    async fn resolve_ref(&self, cred: &Credential, repo: &str, r#ref: &str) -> Result<CommitSha>;
    /// The `Authorization` header value `git` sends over HTTPS.
    fn git_auth_header(&self, cred: &Credential) -> SecretString;
    /// The HTTPS clone URL (never with a credential in it).
    fn clone_url(&self, repo: &str) -> String;
    /// Update the comment carrying `marker`, or create it. Returns its URL.
    async fn upsert_pr_comment(
        &self,
        cred: &Credential,
        pr: &PrRef,
        marker: &str,
        body: &str,
    ) -> Result<String>;
}

/// Client options (tests shorten the device flow's polling interval).
#[derive(Debug, Clone)]
pub struct Options {
    /// One second of the polling interval a provider asks for.
    pub poll_unit: Duration,
    /// GitLab's PKCE fallback listens on `127.0.0.1:<port>`.
    pub pkce_port: u16,
    /// How long the PKCE fallback waits for the browser.
    pub pkce_timeout: Duration,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            poll_unit: Duration::from_secs(1),
            pkce_port: gitlab::PKCE_PORT,
            pkce_timeout: Duration::from_secs(300),
        }
    }
}

/// The client for `kind` at `endpoints`.
pub fn provider(
    kind: ProviderKind,
    endpoints: Endpoints,
    options: Options,
) -> Result<Box<dyn Provider>> {
    Ok(match kind {
        ProviderKind::Github => Box::new(github::GitHub::new(endpoints, options)?),
        ProviderKind::Gitlab => Box::new(gitlab::GitLab::new(endpoints, options)?),
        ProviderKind::Bitbucket => Box::new(bitbucket::Bitbucket::new(endpoints, options)?),
        ProviderKind::Azure => Box::new(azure::Azure::new(endpoints, options)?),
    })
}

/// Make sure a body carries the marker, as its first line.
pub fn with_marker(marker: &str, body: &str) -> String {
    if body.contains(marker) {
        body.to_string()
    } else {
        format!("{marker}\n{body}")
    }
}

/// `Basic base64(user:secret)`.
pub(crate) fn basic(user: &str, secret: &str) -> SecretString {
    use base64::Engine;
    let raw = format!("{user}:{secret}");
    SecretString::from(format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(raw.as_bytes())
    ))
}

/// `Bearer <token>`.
pub(crate) fn bearer(token: &SecretString) -> SecretString {
    SecretString::from(format!("Bearer {}", token.expose_secret()))
}

/// Percent-encode one URL path segment or query value.
pub fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Encode each `/`-separated part of a path but keep the slashes.
pub(crate) fn enc_path(s: &str) -> String {
    s.split('/').map(enc).collect::<Vec<_>>().join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_and_self_hosted_endpoints() {
        let gh = Endpoints::for_host(ProviderKind::Github, None).unwrap();
        assert_eq!(gh.api, "https://api.github.com");
        assert_eq!(gh.web, "https://github.com");
        let ghes = Endpoints::for_host(ProviderKind::Github, Some("git.acme.io")).unwrap();
        assert_eq!(ghes.api, "https://git.acme.io/api/v3");
        let gl = Endpoints::for_host(ProviderKind::Gitlab, Some("gitlab.acme.io")).unwrap();
        assert_eq!(gl.api, "https://gitlab.acme.io/api/v4");
        assert!(Endpoints::for_host(ProviderKind::Azure, Some("tfs.acme.io")).is_err());
        assert!(Endpoints::for_host(ProviderKind::Bitbucket, Some("bitbucket.org")).is_ok());
    }

    #[test]
    fn overrides_replace_origins() {
        let lookup = |k: &str| match k {
            "RELICDIG_GITHUB_WEB_URL" => Some("http://127.0.0.1:9/".to_string()),
            "RELICDIG_GITHUB_API_URL" => Some("http://127.0.0.1:9/api/v3".to_string()),
            _ => None,
        };
        let e = Endpoints::for_host(ProviderKind::Github, None)
            .unwrap()
            .with_overrides(ProviderKind::Github, &lookup);
        assert_eq!(e.web, "http://127.0.0.1:9");
        assert_eq!(e.api, "http://127.0.0.1:9/api/v3");
        assert_eq!(e.host, "github.com");
    }

    #[test]
    fn credentials_never_debug_print_tokens() {
        let c = Credential::from_token(
            ProviderKind::Github,
            "github.com",
            SecretString::from("ghp_supersecretvalue123"),
            TokenType::Pat,
            Origin::Env("RELICDIG_GITHUB_TOKEN".into()),
        );
        assert!(!format!("{c:?}").contains("supersecret"));
    }

    #[test]
    fn shas_and_encoding() {
        assert!(CommitSha::parse("9f3c2a1").is_none());
        let s = CommitSha::parse(&"a".repeat(40)).unwrap();
        assert_eq!(s.short().len(), 12);
        assert!(looks_like_sha("9f3c2a1"));
        assert!(!looks_like_sha("main"));
        assert_eq!(enc("release/2.4"), "release%2F2.4");
        assert_eq!(enc_path("My Project/repo"), "My%20Project/repo");
        assert_eq!(
            with_marker(SUMMARY_MARKER, "hi"),
            "<!-- relicdig:summary -->\nhi"
        );
    }
}
