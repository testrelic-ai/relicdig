// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The clone cache: one partial bare mirror per repository
//! (`<cache>/repos/<provider>/<host>/<owner>/<repo>.git`, fetched with
//! `--filter=blob:none`) and one worktree per source and commit
//! (`<run dir>/work/<source>@<sha12>`), through the system `git`.
//!
//! Credentials reach `git` only as `GIT_CONFIG_COUNT` / `GIT_CONFIG_KEY_n` /
//! `GIT_CONFIG_VALUE_n` environment variables setting
//! `http.<origin>/.extraHeader`, so they never appear in argv, a URL or a
//! config file. Every call also sets `GIT_TERMINAL_PROMPT=0`, clears the
//! credential helpers and points `core.hooksPath` at an empty folder, so no
//! prompt, credential manager or repository hook ever runs.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use secrecy::{ExposeSecret, SecretString};

use crate::{CommitSha, Error, ProviderKind, Result, looks_like_sha};

/// The oldest `git` that reads `GIT_CONFIG_COUNT`.
pub const MIN_GIT: (u32, u32) = (2, 31);

/// Credentials for one Git origin.
pub struct Auth {
    /// e.g. `https://github.com`
    pub origin: String,
    /// The full `Authorization` header value.
    pub header: SecretString,
}

/// Runs the system `git`.
pub struct Git {
    exe: String,
    hooks: PathBuf,
    argv_log: Option<PathBuf>,
    extra: Vec<(String, String)>,
}

/// Replace characters Windows refuses in a folder name.
fn safe_component(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    match s.as_str() {
        "" | "." | ".." => "_".into(),
        _ => s,
    }
}

/// `<cache>/repos/<provider>/<host>/<owner>/<repo>.git`
pub fn mirror_path(repos: &Path, kind: ProviderKind, host: &str, repo: &str) -> PathBuf {
    let mut p = repos.join(kind.as_str()).join(safe_component(host));
    let parts: Vec<&str> = repo.split('/').filter(|s| !s.is_empty()).collect();
    for (i, part) in parts.iter().enumerate() {
        if i + 1 == parts.len() {
            p.push(format!("{}.git", safe_component(part)));
        } else {
            p.push(safe_component(part));
        }
    }
    p
}

/// `<work>/<source>@<sha12>`
pub fn worktree_path(work: &Path, source: &str, commit: &CommitSha) -> PathBuf {
    work.join(format!("{}@{}", safe_component(source), commit.short()))
}

/// What to check out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Want {
    /// A commit the provider's API already resolved.
    Commit(CommitSha),
    /// A branch, tag or SHA to resolve from the mirror; `None` is the
    /// remote's default branch.
    Ref(Option<String>),
}

/// One source to bring up to date.
pub struct SyncSpec<'a> {
    pub mirror: PathBuf,
    pub url: String,
    pub auth: Option<&'a Auth>,
    pub want: Want,
    /// `<run dir>/work`
    pub work: PathBuf,
    pub source: String,
    /// Folders for a cone-mode sparse checkout; empty checks out everything.
    pub sparse: Vec<String>,
    pub submodules: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Synced {
    pub commit: CommitSha,
    pub worktree: PathBuf,
    /// The default branch's name, when the spec named no ref.
    pub default_branch: Option<String>,
    /// The mirror was fetched (or cloned) during this sync.
    pub fetched: bool,
    /// The worktree was already at this commit.
    pub reused: bool,
}

/// `(major, minor, patch)` from `git version 2.55.0.windows.3`.
pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let v = s
        .split_whitespace()
        .find(|w| w.starts_with(|c: char| c.is_ascii_digit()))?;
    let mut it = v.split('.').map(|p| {
        p.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse::<u32>()
            .ok()
    });
    Some((it.next()??, it.next()??, it.next().flatten().unwrap_or(0)))
}

impl Git {
    /// `git` (or `RELICDIG_GIT`), with the empty hooks folder under `cache`.
    /// `argv_log` receives every argument list, one JSON array per line
    /// (the token-leak test reads it).
    pub fn new(exe: Option<String>, cache: &Path, argv_log: Option<PathBuf>) -> Result<Git> {
        let hooks = cache.join("empty-hooks");
        std::fs::create_dir_all(&hooks).map_err(|e| Error::io(&hooks, e))?;
        Ok(Git {
            exe: exe.unwrap_or_else(|| "git".into()),
            hooks,
            argv_log,
            extra: Vec::new(),
        })
    }

    /// Also set `key=value` on every call (tests allow `file://` submodules).
    pub fn with_config(mut self, key: &str, value: &str) -> Git {
        self.extra.push((key.into(), value.into()));
        self
    }

    /// The installed version, or an error when it is older than 2.31.
    pub async fn check_version(&self) -> Result<String> {
        let out = self
            .run(None, &["--version"], None, &[])
            .await
            .map_err(|_| {
                Error::Git(format!(
                    "cannot run `{}`; Git sources need git {}.{} or later on PATH",
                    self.exe, MIN_GIT.0, MIN_GIT.1
                ))
            })?;
        let v = parse_version(&out).ok_or_else(|| {
            Error::Git(format!("cannot read the git version from `{}`", out.trim()))
        })?;
        if (v.0, v.1) < MIN_GIT {
            return Err(Error::Git(format!(
                "git {}.{}.{} is too old; Git sources need {}.{} or later (it passes credentials through GIT_CONFIG_COUNT)",
                v.0, v.1, v.2, MIN_GIT.0, MIN_GIT.1
            )));
        }
        Ok(out.trim().to_string())
    }

    /// Run `git args` and return its stdout.
    async fn run(
        &self,
        cwd: Option<&Path>,
        args: &[&str],
        auth: Option<&Auth>,
        env: &[(&str, &str)],
    ) -> Result<String> {
        let mut config: Vec<(String, String)> = vec![
            ("core.hooksPath".into(), self.hooks.display().to_string()),
            // An empty value clears every configured helper (no credential
            // manager pop-ups, nothing cached).
            ("credential.helper".into(), String::new()),
            ("core.longpaths".into(), "true".into()),
            ("submodule.recurse".into(), "false".into()),
            ("advice.detachedHead".into(), "false".into()),
        ];
        config.extend(self.extra.iter().cloned());
        if let Some(a) = auth {
            config.push((
                format!("http.{}/.extraHeader", a.origin.trim_end_matches('/')),
                format!("Authorization: {}", a.header.expose_secret()),
            ));
        }
        tracing::debug!(target: "rd_git::git", cwd = ?cwd, "git {}", args.join(" "));
        if let Some(log) = &self.argv_log {
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
            {
                let _ = writeln!(f, "{}", serde_json::to_string(args).unwrap_or_default());
            }
        }
        let mut cmd = tokio::process::Command::new(&self.exe);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .env("GIT_ASKPASS", "")
            .env("SSH_ASKPASS", "")
            .env("GIT_CONFIG_COUNT", config.len().to_string());
        for v in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_CONFIG_PARAMETERS",
        ] {
            cmd.env_remove(v);
        }
        for (i, (k, v)) in config.iter().enumerate() {
            cmd.env(format!("GIT_CONFIG_KEY_{i}"), k)
                .env(format!("GIT_CONFIG_VALUE_{i}"), v);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        if let Some(d) = cwd {
            cmd.current_dir(d);
        }
        let out = cmd
            .output()
            .await
            .map_err(|e| Error::Git(format!("cannot run `{}`: {e}", self.exe)))?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = stderr
            .lines()
            .filter(|l| !l.trim().is_empty())
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        Err(Error::Git(format!(
            "`git {}` failed ({}): {}",
            args.first().copied().unwrap_or(""),
            out.status,
            tail.join(" | ")
        )))
    }

    async fn ok(&self, cwd: Option<&Path>, args: &[&str], env: &[(&str, &str)]) -> bool {
        self.run(cwd, args, None, env).await.is_ok()
    }

    /// Clone the mirror when it is missing. Returns whether it cloned.
    async fn ensure_mirror(&self, s: &SyncSpec<'_>) -> Result<bool> {
        let m = &s.mirror;
        let m_str = m.display().to_string();
        if m.join("HEAD").is_file()
            && self
                .ok(
                    None,
                    &["-C", &m_str, "rev-parse", "--is-bare-repository"],
                    &[],
                )
                .await
        {
            let url = self
                .run(
                    None,
                    &["-C", &m_str, "config", "--get", "remote.origin.url"],
                    None,
                    &[],
                )
                .await
                .unwrap_or_default();
            if url.trim() != s.url {
                self.run(
                    None,
                    &["-C", &m_str, "config", "remote.origin.url", &s.url],
                    None,
                    &[],
                )
                .await?;
            }
            return Ok(false);
        }
        if m.exists() {
            std::fs::remove_dir_all(m).map_err(|e| Error::io(m, e))?;
        }
        if let Some(parent) = m.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
        }
        let res = self
            .run(
                None,
                &[
                    "clone",
                    "--bare",
                    "--quiet",
                    "--filter=blob:none",
                    "--",
                    &s.url,
                    &m_str,
                ],
                s.auth,
                &[],
            )
            .await;
        if let Err(e) = res {
            let _ = std::fs::remove_dir_all(m);
            return Err(e);
        }
        Ok(true)
    }

    async fn fetch_all(&self, s: &SyncSpec<'_>) -> Result<()> {
        let m = s.mirror.display().to_string();
        self.run(
            None,
            &[
                "-C",
                &m,
                "fetch",
                "--quiet",
                "--prune",
                "--filter=blob:none",
                "origin",
                "+refs/heads/*:refs/heads/*",
                "+refs/tags/*:refs/tags/*",
            ],
            s.auth,
            &[],
        )
        .await
        .map(drop)
    }

    async fn fetch_one(&self, s: &SyncSpec<'_>, what: &str) -> Result<()> {
        let m = s.mirror.display().to_string();
        let spec = if what.starts_with("refs/") {
            format!("+{what}:{what}")
        } else {
            what.to_string()
        };
        self.run(
            None,
            &[
                "-C",
                &m,
                "fetch",
                "--quiet",
                "--filter=blob:none",
                "origin",
                &spec,
            ],
            s.auth,
            &[],
        )
        .await
        .map(drop)
    }

    async fn has_commit(&self, dir: &Path, sha: &str) -> bool {
        let d = dir.display().to_string();
        let obj = format!("{sha}^{{commit}}");
        // Never fetch a missing object lazily just to answer this.
        self.ok(
            None,
            &["-C", &d, "cat-file", "-e", &obj],
            &[("GIT_NO_LAZY_FETCH", "1")],
        )
        .await
    }

    async fn rev_parse(&self, dir: &Path, rev: &str) -> Option<CommitSha> {
        let d = dir.display().to_string();
        let obj = format!("{rev}^{{commit}}");
        self.run(
            None,
            &[
                "-C",
                &d,
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &obj,
            ],
            None,
            &[("GIT_NO_LAZY_FETCH", "1")],
        )
        .await
        .ok()
        .and_then(|o| CommitSha::parse(&o))
    }

    async fn default_branch(&self, s: &SyncSpec<'_>) -> Result<String> {
        let m = s.mirror.display().to_string();
        let out = self
            .run(
                None,
                &["-C", &m, "ls-remote", "--symref", "origin", "HEAD"],
                s.auth,
                &[],
            )
            .await?;
        for line in out.lines() {
            if let Some(rest) = line.strip_prefix("ref: refs/heads/") {
                if let Some(name) = rest.split('\t').next() {
                    return Ok(name.trim().to_string());
                }
            }
        }
        let head = self
            .run(
                None,
                &["-C", &m, "symbolic-ref", "--short", "HEAD"],
                None,
                &[],
            )
            .await?;
        Ok(head.trim().to_string())
    }

    async fn resolve(&self, s: &SyncSpec<'_>, r: &str) -> Result<CommitSha> {
        if r.starts_with('-') || r.contains("..") || r.contains(char::is_whitespace) {
            return Err(Error::Usage(format!("`{r}` is not a valid Git ref")));
        }
        let candidates: Vec<String> = if r.starts_with("refs/") {
            vec![r.to_string()]
        } else {
            vec![
                format!("refs/heads/{r}"),
                format!("refs/tags/{r}"),
                r.to_string(),
            ]
        };
        for c in &candidates {
            if let Some(sha) = self.rev_parse(&s.mirror, c).await {
                return Ok(sha);
            }
        }
        // A commit on no branch, or a ref outside heads and tags (e.g. a
        // pull request's ref): fetch it by name.
        if (r.starts_with("refs/") || CommitSha::parse(r).is_some())
            && self.fetch_one(s, r).await.is_ok()
        {
            if let Some(sha) = self.rev_parse(&s.mirror, r).await {
                return Ok(sha);
            }
        }
        let hint = if looks_like_sha(r) && CommitSha::parse(r).is_none() {
            " (an abbreviated SHA only resolves when a branch or tag contains it; use the full SHA)"
        } else {
            ""
        };
        Err(Error::NotFound {
            what: format!("ref `{r}` in {}{hint}", s.url),
            host: url::Url::parse(&s.url)
                .ok()
                .and_then(|u| u.host_str().map(String::from))
                .unwrap_or_default(),
        })
    }

    /// Bring one source up to date: mirror, commit, worktree.
    pub async fn sync(&self, s: &SyncSpec<'_>) -> Result<Synced> {
        let mut fetched = self.ensure_mirror(s).await?;
        let mut default_branch = None;
        let commit = match &s.want {
            Want::Commit(sha) => {
                if !self.has_commit(&s.mirror, sha.as_str()).await {
                    if !fetched {
                        self.fetch_all(s).await?;
                        fetched = true;
                    }
                    if !self.has_commit(&s.mirror, sha.as_str()).await {
                        self.fetch_one(s, sha.as_str()).await?;
                    }
                    if !self.has_commit(&s.mirror, sha.as_str()).await {
                        return Err(Error::Git(format!(
                            "commit {sha} is not in {} after fetching it",
                            s.url
                        )));
                    }
                }
                sha.clone()
            }
            Want::Ref(r) => {
                if !fetched {
                    self.fetch_all(s).await?;
                    fetched = true;
                }
                let r = match r {
                    Some(r) => r.clone(),
                    None => {
                        let b = self.default_branch(s).await?;
                        default_branch = Some(b.clone());
                        b
                    }
                };
                self.resolve(s, &r).await?
            }
        };
        let (worktree, reused) = self.worktree(s, &commit).await?;
        Ok(Synced {
            commit,
            worktree,
            default_branch,
            fetched,
            reused,
        })
    }

    async fn apply_sparse(&self, s: &SyncSpec<'_>, wt: &str) -> Result<()> {
        if s.sparse.is_empty() {
            let on = self
                .run(
                    None,
                    &["-C", wt, "config", "--get", "core.sparseCheckout"],
                    None,
                    &[],
                )
                .await
                .unwrap_or_default();
            if on.trim() == "true" {
                self.run(None, &["-C", wt, "sparse-checkout", "disable"], s.auth, &[])
                    .await?;
            }
            return Ok(());
        }
        let mut args = vec!["-C", wt, "sparse-checkout", "set", "--cone", "--"];
        args.extend(s.sparse.iter().map(String::as_str));
        self.run(None, &args, s.auth, &[]).await.map(drop)
    }

    async fn worktree(&self, s: &SyncSpec<'_>, commit: &CommitSha) -> Result<(PathBuf, bool)> {
        let path = worktree_path(&s.work, &s.source, commit);
        let wt = path.display().to_string();
        let m = s.mirror.display().to_string();
        if path.exists() {
            let head = self
                .run(None, &["-C", &wt, "rev-parse", "HEAD"], None, &[])
                .await
                .ok()
                .and_then(|h| CommitSha::parse(&h));
            if head.as_ref() == Some(commit) {
                self.apply_sparse(s, &wt).await?;
                if s.submodules {
                    self.submodules(s, &wt).await?;
                }
                return Ok((path, true));
            }
            // A worktree whose mirror was cleaned, or a half-made one.
            std::fs::remove_dir_all(&path).map_err(|e| Error::io(&path, e))?;
        }
        std::fs::create_dir_all(&s.work).map_err(|e| Error::io(&s.work, e))?;
        let _ = self
            .run(None, &["-C", &m, "worktree", "prune"], None, &[])
            .await;
        let made = async {
            if s.sparse.is_empty() {
                self.run(
                    None,
                    &[
                        "-C",
                        &m,
                        "worktree",
                        "add",
                        "--detach",
                        "--quiet",
                        &wt,
                        commit.as_str(),
                    ],
                    s.auth,
                    &[],
                )
                .await?;
            } else {
                self.run(
                    None,
                    &[
                        "-C",
                        &m,
                        "worktree",
                        "add",
                        "--detach",
                        "--no-checkout",
                        "--quiet",
                        &wt,
                        commit.as_str(),
                    ],
                    s.auth,
                    &[],
                )
                .await?;
                self.apply_sparse(s, &wt).await?;
                self.run(
                    None,
                    &[
                        "-C",
                        &wt,
                        "checkout",
                        "--quiet",
                        "--detach",
                        commit.as_str(),
                    ],
                    s.auth,
                    &[],
                )
                .await?;
            }
            if s.submodules {
                self.submodules(s, &wt).await?;
            }
            Ok::<(), Error>(())
        }
        .await;
        if let Err(e) = made {
            let _ = std::fs::remove_dir_all(&path);
            let _ = self
                .run(None, &["-C", &m, "worktree", "prune"], None, &[])
                .await;
            return Err(e);
        }
        Ok((path, false))
    }

    async fn submodules(&self, s: &SyncSpec<'_>, wt: &str) -> Result<()> {
        self.run(
            None,
            &[
                "-C",
                wt,
                "submodule",
                "update",
                "--init",
                "--recursive",
                "--quiet",
            ],
            s.auth,
            &[],
        )
        .await
        .map(drop)
    }

    /// Drop the worktree registrations whose folders are gone.
    pub async fn prune_worktrees(&self, mirror: &Path) {
        let m = mirror.display().to_string();
        let _ = self
            .run(None, &["-C", &m, "worktree", "prune"], None, &[])
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(
            parse_version("git version 2.55.0.windows.3"),
            Some((2, 55, 0))
        );
        assert_eq!(parse_version("git version 2.30.1"), Some((2, 30, 1)));
        assert_eq!(
            parse_version("git version 2.39.5 (Apple Git-154)"),
            Some((2, 39, 5))
        );
    }

    #[test]
    fn paths_are_safe_on_every_os() {
        let p = mirror_path(
            Path::new("cache"),
            ProviderKind::Gitlab,
            "gitlab.acme.io:8443",
            "group/sub/api",
        );
        assert_eq!(
            p,
            Path::new("cache")
                .join("gitlab")
                .join("gitlab.acme.io_8443")
                .join("group")
                .join("sub")
                .join("api.git")
        );
        let p = mirror_path(
            Path::new("c"),
            ProviderKind::Github,
            "github.com",
            "../x/../y",
        );
        assert!(!p.components().any(|c| c == std::path::Component::ParentDir));
        let sha = CommitSha::parse(&"ab".repeat(20)).unwrap();
        assert_eq!(
            worktree_path(Path::new("w"), "web", &sha),
            Path::new("w").join("web@abababababab")
        );
    }
}
