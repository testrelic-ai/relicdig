// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Running a project's commands from remote sources. `install`, `start` and
//! the test command run code from the configured repositories, so the first
//! interactive run shows them and asks once; the answer is remembered per
//! repository and commands hash in the cache folder. CI passes `--yes`;
//! without it, a run that is not interactive stops with exit code 2.

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rd_config::{FrontendMode, RunnerKind, Runtime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::exit::{Code, fail};
use crate::gitsrc::Resolved;
use crate::output::Out;
use crate::project::Project;

#[derive(Serialize, Deserialize, Default)]
struct Approvals {
    #[serde(default)]
    approved: Vec<Approval>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
struct Approval {
    /// `<provider>:<host>:<repo>`
    repo: String,
    commands_sha256: String,
    /// The commands approved, so a later listing with only some of them
    /// (`serve` after `run`) needs no new answer. Older files lack it.
    #[serde(default)]
    commands: Vec<String>,
    #[serde(default)]
    at: String,
}

/// Whether the user already approved every command `r` lists.
fn approved(known: &Approvals, r: &RemoteCommands) -> bool {
    let h = r.sha256();
    known.approved.iter().any(|a| {
        a.repo == r.repo
            && (a.commands_sha256 == h
                || (!a.commands.is_empty() && r.commands.iter().all(|c| a.commands.contains(c))))
    })
}

/// What a run would execute from one remote repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCommands {
    pub repo: String,
    pub commands: Vec<String>,
}

impl RemoteCommands {
    fn sha256(&self) -> String {
        hex::encode(Sha256::digest(self.commands.join("\n").as_bytes()))
    }
}

fn repo_key(r: &Resolved) -> String {
    format!("{}:{}:{}", r.provider, r.host, r.repo)
}

/// The commands a run executes from each Git source, by repository. With
/// `tests` false (`relicdig serve`, `relicdig doctor --start`), only the
/// stack's commands: those never install or run the suite.
pub fn remote_commands(project: &Project, tests: bool) -> Vec<RemoteCommands> {
    let cfg = &project.cfg;
    let mut by_repo: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut add = |source: &str, cmd: String| {
        if let Some(r) = project.git.get(source) {
            let list = by_repo.entry(repo_key(r)).or_default();
            if !list.contains(&cmd) {
                list.push(cmd);
            }
        }
    };
    if tests {
        if let Some(i) = &cfg.e2e.install {
            add(&cfg.e2e.source, format!("e2e install: {i}"));
        }
        match cfg.e2e.runner {
            RunnerKind::Dotnet => add(&cfg.e2e.source, "e2e: dotnet test".into()),
            _ => add(&cfg.e2e.source, format!("e2e: {}", cfg.e2e.command)),
        }
    }
    for b in &cfg.backends {
        let role = if b.name == "backend" {
            "backend".to_string()
        } else {
            format!("backend {}", b.name)
        };
        let what = match (&b.start, &b.entry, b.runtime) {
            (Some(s), _, _) => format!("{role} start: {s}"),
            (None, Some(e), Runtime::Dotnet) => format!("{role}: dotnet build {e}"),
            (None, Some(e), _) => format!("{role}: node {e}"),
            (None, None, _) => continue,
        };
        add(&b.source, what);
    }
    if let Some(f) = &cfg.frontend {
        if f.mode == FrontendMode::Proxy {
            if let Some(s) = f.proxy.as_ref().and_then(|p| p.start.as_ref()) {
                add(&f.source, format!("frontend start: {s}"));
            }
        }
    }
    by_repo
        .into_iter()
        .map(|(repo, commands)| RemoteCommands { repo, commands })
        .collect()
}

fn path(cache: &Path) -> PathBuf {
    cache.join("approvals.json")
}

fn read(cache: &Path) -> Approvals {
    std::fs::read(path(cache))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Make sure the user agreed to run the remote commands of this project;
/// `tests` as in [`remote_commands`].
pub fn check(project: &Project, yes: bool, tests: bool, out: &Out) -> Result<()> {
    let remote = remote_commands(project, tests);
    if remote.is_empty() || yes {
        return Ok(());
    }
    let cache = crate::gitsrc::store()?.dirs().cache.clone();
    let mut known = read(&cache);
    let pending: Vec<&RemoteCommands> = remote.iter().filter(|r| !approved(&known, r)).collect();
    if pending.is_empty() {
        return Ok(());
    }
    let mut listing = String::new();
    for r in &pending {
        listing.push_str(&format!("  {}\n", r.repo));
        for c in &r.commands {
            listing.push_str(&format!("    {c}\n"));
        }
    }
    let interactive = std::io::stdin().is_terminal() && !out.json;
    if !interactive {
        return Err(fail(
            Code::Usage,
            format!(
                "this run executes code from remote repositories for the first time:\n{listing}  fix: pass --yes to allow it (CI), or run once in a terminal to approve these commands"
            ),
        ));
    }
    let mut err = std::io::stderr().lock();
    let _ = write!(
        err,
        "This run executes code from remote repositories:\n{listing}Run these commands? [y/N] "
    );
    let _ = err.flush();
    drop(err);
    let mut answer = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut answer)
        .context("cannot read the answer")?;
    if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        return Err(fail(
            Code::Usage,
            "not approved; nothing was run from the remote repositories",
        ));
    }
    let at = crate::commands::now_rfc3339();
    for r in pending {
        known.approved.push(Approval {
            repo: r.repo.clone(),
            commands_sha256: r.sha256(),
            commands: r.commands.clone(),
            at: at.clone(),
        });
    }
    std::fs::create_dir_all(&cache).ok();
    std::fs::write(path(&cache), serde_json::to_vec_pretty(&known)?)
        .with_context(|| format!("cannot write {}", path(&cache).display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(repo: &str, commands: &[&str]) -> RemoteCommands {
        RemoteCommands {
            repo: repo.into(),
            commands: commands.iter().map(|c| c.to_string()).collect(),
        }
    }

    fn approval(r: &RemoteCommands, with_commands: bool) -> Approval {
        Approval {
            repo: r.repo.clone(),
            commands_sha256: r.sha256(),
            commands: if with_commands {
                r.commands.clone()
            } else {
                Vec::new()
            },
            at: String::new(),
        }
    }

    #[test]
    fn an_approval_covers_the_same_commands_or_fewer_in_the_same_repo() {
        let run = listing(
            "github:github.com:acme/shop",
            &[
                "e2e: npx playwright test",
                "backend: node api/src/server.js",
            ],
        );
        let serve = listing(
            "github:github.com:acme/shop",
            &["backend: node api/src/server.js"],
        );
        let known = Approvals {
            approved: vec![approval(&run, true)],
        };
        assert!(approved(&known, &run));
        assert!(approved(&known, &serve), "serve after run asks nothing");

        // Approving fewer commands never covers more, a changed command or another repo.
        let known = Approvals {
            approved: vec![approval(&serve, true)],
        };
        assert!(!approved(&known, &run));
        let changed = listing(
            "github:github.com:acme/shop",
            &["backend: node api/src/evil.js"],
        );
        assert!(!approved(&known, &changed));
        let other = listing(
            "github:github.com:acme/other",
            &["backend: node api/src/server.js"],
        );
        assert!(!approved(&known, &other));

        // An approval from an older file (hash only) still matches its exact list.
        let known = Approvals {
            approved: vec![approval(&run, false)],
        };
        assert!(approved(&known, &run));
        assert!(!approved(&known, &serve));
    }
}
