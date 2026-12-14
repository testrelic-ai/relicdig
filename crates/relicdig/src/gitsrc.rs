// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Git sources in the CLI: provider clients with their endpoint overrides,
//! credentials (registered for log redaction, refreshed before use), and
//! syncing every Git source of a config into worktrees.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rd_config::{Config, SourceSpec};
use rd_git::cache::{Auth, Git, SyncSpec, Want, mirror_path};
use rd_git::creds::Store;
use rd_git::{Credential, Endpoints, Options, Provider, ProviderKind};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};

use crate::exit::{Code, fail};
use crate::logging;
use crate::output::Out;

pub fn lookup(k: &str) -> Option<String> {
    std::env::var(k).ok()
}

pub fn kind_of(p: rd_config::ProviderKind) -> ProviderKind {
    match p {
        rd_config::ProviderKind::Github => ProviderKind::Github,
        rd_config::ProviderKind::Gitlab => ProviderKind::Gitlab,
        rd_config::ProviderKind::Bitbucket => ProviderKind::Bitbucket,
        rd_config::ProviderKind::Azure => ProviderKind::Azure,
    }
}

pub fn config_kind(p: ProviderKind) -> rd_config::ProviderKind {
    match p {
        ProviderKind::Github => rd_config::ProviderKind::Github,
        ProviderKind::Gitlab => rd_config::ProviderKind::Gitlab,
        ProviderKind::Bitbucket => rd_config::ProviderKind::Bitbucket,
        ProviderKind::Azure => rd_config::ProviderKind::Azure,
    }
}

pub fn kind_arg(p: crate::cli::ProviderArg) -> ProviderKind {
    use crate::cli::ProviderArg as A;
    match p {
        A::Github => ProviderKind::Github,
        A::Gitlab => ProviderKind::Gitlab,
        A::Bitbucket => ProviderKind::Bitbucket,
        A::Azure => ProviderKind::Azure,
    }
}

/// The OAuth client ID compiled into this build, if any. TestRelic's apps
/// are only for the cloud hosts; a self-hosted instance needs its own.
pub fn builtin_client_id(kind: ProviderKind) -> Option<&'static str> {
    match kind {
        ProviderKind::Github => option_env!("RELICDIG_GITHUB_CLIENT_ID"),
        ProviderKind::Gitlab => option_env!("RELICDIG_GITLAB_CLIENT_ID"),
        ProviderKind::Azure => option_env!("RELICDIG_AZURE_CLIENT_ID"),
        ProviderKind::Bitbucket => None,
    }
    .map(str::trim)
    .filter(|s| !s.is_empty())
}

pub fn store() -> Result<Store> {
    Ok(Store::from_env(&lookup)?)
}

/// The effective host: the configured one, or the provider's cloud host.
pub fn host_or_default(kind: ProviderKind, host: Option<&str>) -> String {
    host.map(str::trim)
        .filter(|h| !h.is_empty())
        .unwrap_or(kind.default_host())
        .to_string()
}

/// A client for `kind` at `host`, with the `RELICDIG_<P>_*_URL` overrides.
pub fn client(kind: ProviderKind, host: Option<&str>) -> Result<Box<dyn Provider>> {
    let ep = Endpoints::for_host(kind, host)?.with_overrides(kind, &lookup);
    Ok(rd_git::provider(kind, ep, Options::default())?)
}

/// Redact every secret of a credential, including the Git header built
/// from it, from all log output from now on.
pub fn register(provider: &dyn Provider, cred: &Credential) {
    for s in cred.secrets() {
        logging::register_secret(&s);
    }
    let header = provider.git_auth_header(cred);
    let h = header.expose_secret();
    logging::register_secret(h);
    if let Some((_, value)) = h.split_once(' ') {
        logging::register_secret(value);
    }
}

/// The credential for the provider's host, refreshed when it has expired.
pub async fn credential(store: &Store, provider: &dyn Provider) -> Result<Option<Credential>> {
    let kind = provider.kind();
    let host = provider.endpoints().host.clone();
    let Some(mut cred) = store.find(kind, &host, &lookup)? else {
        return Ok(None);
    };
    register(provider, &cred);
    if cred.needs_refresh(rd_git::now_unix()) {
        tracing::info!(provider = %kind, host = %host, "refreshing an expired token");
        cred = provider.refresh(&cred).await?;
        register(provider, &cred);
        store.update(&cred)?;
    }
    Ok(Some(cred))
}

/// One Git source, checked out.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Resolved {
    pub provider: ProviderKind,
    pub host: String,
    pub repo: String,
    /// The ref asked for, or the default branch's name.
    #[serde(rename = "ref", default)]
    pub git_ref: Option<String>,
    pub commit: String,
    pub worktree: PathBuf,
    /// The worktree, or its `path:` subfolder: the source's folder.
    pub dir: PathBuf,
}

fn state_path(out_dir: &Path) -> PathBuf {
    out_dir.join("work").join("state.json")
}

/// The sources the last sync resolved, for commands that work offline
/// (`report`, `suggest`). Entries that no longer match the config are left out.
pub fn load_state(out_dir: &Path, cfg: &Config) -> BTreeMap<String, Resolved> {
    let Ok(bytes) = std::fs::read(state_path(out_dir)) else {
        return BTreeMap::new();
    };
    let Ok(all) = serde_json::from_slice::<BTreeMap<String, Resolved>>(&bytes) else {
        return BTreeMap::new();
    };
    all.into_iter()
        .filter(|(name, r)| {
            cfg.sources.iter().any(|s| match &s.spec {
                SourceSpec::Git(g) => {
                    &s.name == name
                        && kind_of(g.provider) == r.provider
                        && g.repo == r.repo
                        && host_or_default(r.provider, g.host.as_deref()) == r.host
                        && r.dir.is_dir()
                }
                SourceSpec::Local { .. } => false,
            })
        })
        .collect()
}

fn save_state(out_dir: &Path, all: &BTreeMap<String, Resolved>) -> Result<()> {
    let p = state_path(out_dir);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("cannot create {}", d.display()))?;
    }
    std::fs::write(&p, serde_json::to_vec_pretty(all)?)
        .with_context(|| format!("cannot write {}", p.display()))
}

/// Parse `--ref SOURCE=REF` flags against the config's Git sources.
pub fn parse_refs(cfg: &Config, refs: &[String]) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for r in refs {
        let Some((name, value)) = r.split_once('=') else {
            return Err(fail(
                Code::Usage,
                format!("--ref `{r}` is not SOURCE=REF, e.g. --ref web=feature/x"),
            ));
        };
        let (name, value) = (name.trim(), value.trim());
        match cfg.sources.iter().find(|s| s.name == name) {
            Some(s) if matches!(s.spec, SourceSpec::Git(_)) && !value.is_empty() => {
                out.insert(name.to_string(), value.to_string());
            }
            Some(_) if value.is_empty() => {
                return Err(fail(Code::Usage, format!("--ref {name}= names no ref")));
            }
            Some(_) => {
                return Err(fail(
                    Code::Usage,
                    format!(
                        "--ref {name}=…: source `{name}` is a local folder, not a Git repository"
                    ),
                ));
            }
            None => {
                let names: Vec<&str> = cfg.sources.iter().map(|s| s.name.as_str()).collect();
                return Err(fail(
                    Code::Usage,
                    format!(
                        "--ref {name}=…: there is no source `{name}` (sources: {})",
                        names.join(", ")
                    ),
                ));
            }
        }
    }
    Ok(out)
}

/// Folders a `path:` source needs: the subfolder, plus role roots that
/// reach outside it.
fn sparse_dirs(cfg: &Config, name: &str, sub: &str) -> Vec<String> {
    let sub = sub.trim_matches('/').to_string();
    let mut dirs = vec![sub.clone()];
    let mut roots: Vec<&str> = Vec::new();
    if let Some(f) = cfg.frontend.as_ref().filter(|f| f.source == name) {
        roots.push(&f.root);
        roots.push(&f.serve_dir);
    }
    for b in cfg.backends.iter().filter(|b| b.source == name) {
        roots.push(&b.root);
    }
    if cfg.e2e.source == name {
        roots.push(&cfg.e2e.root);
    }
    for r in roots {
        let p = rd_config::normalize(&Path::new(&sub).join(r));
        let s = p.to_string_lossy().replace('\\', "/");
        let s = s.trim_matches('/').to_string();
        if s.is_empty() || s.starts_with("..") || s == sub || s.starts_with(&format!("{sub}/")) {
            continue;
        }
        if !dirs.contains(&s) {
            dirs.push(s);
        }
    }
    dirs
}

/// Fetch every Git source of `cfg` and check it out under `<out_dir>/work`.
pub async fn sync_sources(
    cfg: &Config,
    out_dir: &Path,
    overrides: &BTreeMap<String, String>,
    out: &Out,
) -> Result<BTreeMap<String, Resolved>> {
    let gits: Vec<_> = cfg
        .sources
        .iter()
        .filter_map(|s| match &s.spec {
            SourceSpec::Git(g) => Some((s.name.clone(), g.clone())),
            SourceSpec::Local { .. } => None,
        })
        .collect();
    let mut done = BTreeMap::new();
    if gits.is_empty() {
        return Ok(done);
    }
    let store = store()?;
    let git = Git::new(
        lookup("RELICDIG_GIT"),
        &store.dirs().cache,
        lookup("RELICDIG_TEST_GIT_ARGV_LOG").map(PathBuf::from),
    )?;
    let version = git
        .check_version()
        .await
        .map_err(|e| fail(Code::Environment, e.to_string()))?;
    tracing::debug!(%version, "git");
    let work = out_dir.join("work");
    for (name, g) in gits {
        let kind = kind_of(g.provider);
        let host = host_or_default(kind, g.host.as_deref());
        let what = format!("source `{name}` ({kind} {})", g.repo);
        let provider = client(kind, g.host.as_deref()).with_context(|| what.clone())?;
        let cred = credential(&store, provider.as_ref())
            .await
            .with_context(|| what.clone())?;
        let wanted = overrides.get(&name).cloned().or(g.git_ref.clone());
        let want = match (&cred, &wanted) {
            (Some(c), Some(r)) if c.can_call_api() => Want::Commit(
                provider
                    .resolve_ref(c, &g.repo, r)
                    .await
                    .with_context(|| what.clone())?,
            ),
            _ => Want::Ref(wanted.clone()),
        };
        let auth = cred.as_ref().map(|c| Auth {
            origin: provider.endpoints().web.clone(),
            header: provider.git_auth_header(c),
        });
        let sparse = g
            .path
            .as_deref()
            .map(|p| sparse_dirs(cfg, &name, p))
            .unwrap_or_default();
        let spec = SyncSpec {
            mirror: mirror_path(&store.dirs().repos(), kind, &host, &g.repo),
            url: provider.clone_url(&g.repo),
            auth: auth.as_ref(),
            want,
            work: work.clone(),
            source: name.clone(),
            sparse,
            submodules: g.submodules,
        };
        let synced = git.sync(&spec).await.map_err(|e| {
            let refused = {
                let m = e.to_string();
                m.contains("Authentication failed") || m.contains("403") || m.contains("401")
            };
            let hint = match &cred {
                None => format!(
                    "; if the repository is private, run `{}` or set RELICDIG_{}_TOKEN",
                    rd_git::login_command(kind, &host),
                    kind.env_name()
                ),
                Some(c) if refused => format!(
                    "; git refused the credential from {} (check that it can read this repository; see docs/providers.md)",
                    c.origin
                ),
                Some(_) => String::new(),
            };
            anyhow::Error::new(e).context(format!("{what}{hint}"))
        })?;
        let dir = match &g.path {
            Some(p) => synced.worktree.join(p.trim_matches('/')),
            None => synced.worktree.clone(),
        };
        let shown_ref = wanted.clone().or(synced.default_branch.clone());
        out.line(&format!(
            "      source {name}: {kind} {}{} @ {} → {} ({})",
            g.repo,
            if host == kind.default_host() {
                String::new()
            } else {
                format!(" on {host}")
            },
            shown_ref.as_deref().unwrap_or("HEAD"),
            synced.commit.short(),
            if synced.reused {
                "worktree reused"
            } else if synced.fetched {
                "fetched"
            } else {
                "from cache"
            }
        ));
        done.insert(
            name,
            Resolved {
                provider: kind,
                host,
                repo: g.repo.clone(),
                git_ref: shown_ref,
                commit: synced.commit.0.clone(),
                worktree: synced.worktree,
                dir,
            },
        );
    }
    let mut state = load_state(out_dir, cfg);
    state.extend(done.clone());
    save_state(out_dir, &state)?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(dir: &Path, yaml: &str) -> Config {
        std::fs::write(dir.join("relicdig.yaml"), yaml).unwrap();
        rd_config::load(None, dir, &|_| None).unwrap()
    }

    #[test]
    fn refs_are_checked_against_git_sources() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("e2e")).unwrap();
        let c = cfg(
            tmp.path(),
            "version: 1\nsources:\n  web: { git: { provider: github, repo: acme/web } }\n  qa: { path: e2e }\nfrontend: { source: web, root: src }\ne2e: { source: qa, root: . }\n",
        );
        let ok = parse_refs(&c, &["web=feature/x".into()]).unwrap();
        assert_eq!(ok["web"], "feature/x");
        for bad in ["web", "qa=main", "nope=main", "web="] {
            assert!(parse_refs(&c, &[bad.into()]).is_err(), "{bad}");
        }
    }

    #[test]
    fn sparse_dirs_cover_the_subfolder_and_roots_outside_it() {
        let tmp = tempfile::tempdir().unwrap();
        let c = cfg(
            tmp.path(),
            "version: 1\nsources:\n  mono: { git: { provider: github, repo: acme/mono, path: apps/web } }\nfrontend: { source: mono, root: src }\nbackend: { source: mono, root: ../../services/api, runtime: node, entry: server.js }\ne2e: { source: mono, root: e2e }\n",
        );
        assert_eq!(
            sparse_dirs(&c, "mono", "apps/web/"),
            vec!["apps/web".to_string(), "services/api".to_string()]
        );
    }
}
