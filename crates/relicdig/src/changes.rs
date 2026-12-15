// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The files a change touches in each source, for `impact` and `publish`:
//! `git diff --unified=0` between a base and a head (or the working tree),
//! placed in their source and role, with code files scanned at the head.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use rd_publish::diff::{self, Change};
use rd_publish::{ChangedFile, Role};

use crate::exit::{Code, fail};
use crate::project::Project;

/// Run git in `dir` with no prompts and no hooks.
fn git(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.hooksPath=", "-c", "color.ui=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| fail(Code::Environment, format!("cannot run git: {e}")))?;
    Ok(out)
}

fn git_text(dir: &Path, args: &[&str]) -> Result<String> {
    let out = git(dir, args)?;
    if !out.status.success() {
        anyhow::bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A path in one spelling: resolved links, long names (git prints
/// `C:/Users/runneradmin/...` where a temp folder may be `C:\Users\RUNNER~1\...`),
/// and no `\\?\` prefix.
fn canonical(p: &Path) -> PathBuf {
    let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = c.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => c,
    }
}

/// The repository root containing `dir`, if it is in one.
pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    let out = git(dir, &["rev-parse", "--show-toplevel"]).ok()?;
    out.status
        .success()
        .then(|| canonical(Path::new(String::from_utf8_lossy(&out.stdout).trim())))
}

/// A ref as a commit SHA; `origin/x` falls back to `x` (Git sources keep
/// their branches without the remote's name).
fn resolve(repo: &Path, r: &str) -> Result<String> {
    for cand in [r.to_string(), r.trim_start_matches("origin/").to_string()] {
        let out = git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{cand}^{{commit}}"),
            ],
        )?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).trim().to_string());
        }
    }
    Err(fail(
        Code::Usage,
        format!(
            "`{r}` is not a commit in {}; fetch it first (for example `git fetch origin {}`)",
            repo.display(),
            r.trim_start_matches("origin/")
        ),
    ))
}

fn rel(path: &Path, base: &Path) -> Option<String> {
    let norm = |p: &Path| {
        let s = rd_config::normalize(p).to_string_lossy().replace('\\', "/");
        if cfg!(windows) {
            s.to_ascii_lowercase()
        } else {
            s
        }
    };
    let (p, b) = (norm(path), norm(base));
    let b = b.trim_end_matches('/');
    if p == b {
        Some(String::new())
    } else {
        p.strip_prefix(&format!("{b}/")).map(String::from)
    }
}

fn under(path: &str, root: &str) -> bool {
    let root = root.trim_matches('/');
    root.is_empty() || root == "." || path == root || path.starts_with(&format!("{root}/"))
}

/// The change between `base` and `head` (or the working tree) in every source.
pub struct Changes {
    pub files: Vec<ChangedFile>,
    /// Head commit of each repository, by repository root.
    pub heads: BTreeMap<PathBuf, String>,
}

pub fn collect(project: &Project, base: &str, head: Option<&str>) -> Result<Changes> {
    let cfg = &project.cfg;
    // Source name -> (folder, repository root).
    let mut repos: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut dirs: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (name, dir) in &project.source_dirs {
        if let Some(root) = repo_root(dir) {
            repos.insert(name.clone(), root);
            dirs.insert(name.clone(), canonical(dir));
        }
    }
    if repos.is_empty() {
        return Err(fail(
            Code::Environment,
            "no source of this config is in a Git repository, so there is no change to compare",
        ));
    }
    let rel_root = |root: &str| -> String {
        root.replace('\\', "/")
            .trim_start_matches("./")
            .trim_end_matches('/')
            .to_string()
    };
    let mut out = Changes {
        files: Vec::new(),
        heads: BTreeMap::new(),
    };
    let mut done: BTreeMap<PathBuf, ()> = BTreeMap::new();
    for root in repos.values() {
        if done.insert(root.clone(), ()).is_some() {
            continue;
        }
        let base_sha = resolve(root, base)?;
        let (diff_text, head_sha, untracked) = match head {
            Some(h) => {
                let head_sha = resolve(root, h)?;
                let d = git_text(
                    root,
                    &[
                        "diff",
                        "--unified=0",
                        "--no-renames",
                        "--no-ext-diff",
                        &format!("{base_sha}...{head_sha}"),
                    ],
                )?;
                (d, head_sha, Vec::new())
            }
            None => {
                let mb = git_text(root, &["merge-base", &base_sha, "HEAD"])?
                    .trim()
                    .to_string();
                let d = git_text(
                    root,
                    &["diff", "--unified=0", "--no-renames", "--no-ext-diff", &mb],
                )?;
                let untracked: Vec<String> =
                    git_text(root, &["ls-files", "--others", "--exclude-standard"])?
                        .lines()
                        .map(String::from)
                        .collect();
                let head_sha = git_text(root, &["rev-parse", "HEAD"])?.trim().to_string();
                (d, head_sha, untracked)
            }
        };
        out.heads.insert(root.clone(), head_sha.clone());
        let mut diffs = diff::parse(&diff_text);
        for path in untracked {
            let text = std::fs::read_to_string(root.join(&path)).unwrap_or_default();
            diffs.push(diff::FileDiff {
                lines: (1..=text.lines().count().max(1) as u32).collect(),
                path,
                change: Change::Added,
                binary: false,
            });
        }
        for d in diffs {
            let abs = root.join(&d.path);
            // The source whose folder holds the file (the deepest, if nested).
            let Some((source, _dir, path)) = dirs
                .iter()
                .filter(|(n, _)| repos.get(*n) == Some(root))
                .filter_map(|(n, dir)| rel(&abs, dir).map(|p| (n.clone(), dir.clone(), p)))
                .min_by_key(|(_, _, p)| p.len())
            else {
                continue;
            };
            let in_frontend = cfg
                .frontend
                .as_ref()
                .is_some_and(|f| f.source == source && under(&path, &rel_root(&f.root)));
            let in_backend = cfg
                .backends
                .iter()
                .any(|b| b.source == source && under(&path, &rel_root(&b.root)));
            let in_tests = cfg.e2e.source == source && under(&path, &rel_root(&cfg.e2e.root));
            let lang = rd_scan::Lang::from_path(Path::new(&path));
            let is_test_file = rd_scan::discover::is_test_file(Path::new(&path));
            let role = if in_tests || is_test_file {
                Role::Tests
            } else if (in_frontend || in_backend) && lang.is_some() && !path.ends_with(".d.ts") {
                Role::Code
            } else {
                Role::Other
            };
            let head_scan = if role == Role::Code && d.change != Change::Deleted && !d.binary {
                let text = match head {
                    Some(_) => git_text(root, &["show", &format!("{head_sha}:{}", d.path)]).ok(),
                    None => std::fs::read_to_string(&abs).ok(),
                };
                text.and_then(|t| {
                    rd_scan::scan_source(&source, &path, lang?, &t)
                        .with_context(|| format!("scanning {}", d.path))
                        .ok()
                })
            } else {
                None
            };
            out.files.push(ChangedFile {
                source,
                path,
                display: d.path.clone(),
                change: d.change,
                binary: d.binary,
                role,
                lines: d.lines,
                head: head_scan,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_and_relative_paths() {
        assert!(under("frontend/src/app.js", "frontend/src"));
        assert!(!under("frontend/srcx/app.js", "frontend/src"));
        assert!(under("anything.js", "."));
        assert_eq!(
            rel(Path::new("/r/a/b/c.js"), Path::new("/r/a")).as_deref(),
            Some("b/c.js")
        );
        assert_eq!(rel(Path::new("/r/ab/c.js"), Path::new("/r/a")), None);
    }
}
