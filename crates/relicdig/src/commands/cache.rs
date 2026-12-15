// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `relicdig cache clean [--repos] [--runs --keep N]`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::json;

use crate::cli::Global;
use crate::exit::{Code, fail};
use crate::gitsrc;
use crate::output::Out;
use crate::project::Project;

/// Run folders, oldest first (run IDs start with a UTC timestamp).
fn runs(out_dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(out_dir.join("runs"))
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Worktree folders the kept runs and the last sync still point at.
fn used_worktrees(out_dir: &Path, kept: &[String]) -> BTreeSet<PathBuf> {
    let mut used = BTreeSet::new();
    let work = out_dir.join("work");
    let mut add = |p: &Path| {
        // `<work>/<source>@<sha12>[/<path:>]` -> `<work>/<source>@<sha12>`
        if let Ok(rest) = p.strip_prefix(&work) {
            if let Some(first) = rest.components().next() {
                used.insert(work.join(first.as_os_str()));
            }
        }
    };
    for id in kept {
        let f = out_dir.join("runs").join(id).join("results.json");
        let Ok(bytes) = std::fs::read(&f) else {
            continue;
        };
        if let Ok(r) = serde_json::from_slice::<rd_model::Results>(&bytes) {
            for s in r.sources {
                if let Some(p) = s.path {
                    add(Path::new(&p));
                }
            }
        }
    }
    if let Ok(bytes) = std::fs::read(work.join("state.json")) {
        if let Ok(state) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            for v in state.as_object().into_iter().flat_map(|m| m.values()) {
                if let Some(p) = v.get("worktree").and_then(|w| w.as_str()) {
                    add(Path::new(p));
                }
            }
        }
    }
    used
}

pub fn clean(global: &Global, repos: bool, runs_too: bool, keep: usize, out: &Out) -> Result<Code> {
    if !repos && !runs_too {
        return Err(fail(
            Code::Usage,
            "say what to clean: --repos (cached clones) and/or --runs (old runs; --keep N, default 5)",
        ));
    }
    if repos {
        let dir = gitsrc::store()?.dirs().repos();
        if dir.exists() {
            std::fs::remove_dir_all(&dir)
                .with_context(|| format!("cannot remove {}", dir.display()))?;
        }
        out.event(
            "cache_cleaned",
            json!({ "what": "repos", "path": dir.display().to_string() }),
        );
        out.result(&format!("Removed the cached clones in {}", dir.display()));
    }
    if runs_too {
        let cwd = std::env::current_dir()?;
        let out_dir = match (&global.run_dir, Project::load_optional(global)?) {
            (Some(p), _) if p.is_absolute() => p.clone(),
            (Some(p), _) => cwd.join(p),
            (None, Some(project)) => project.out_dir,
            (None, None) => cwd.join(".relicdig"),
        };
        let all = runs(&out_dir);
        let latest = crate::store::resolve_run(&out_dir, "latest").ok();
        let cut = all.len().saturating_sub(keep);
        let (old, kept): (Vec<String>, Vec<String>) = all
            .iter()
            .enumerate()
            .map(|(i, id)| (i < cut && Some(id) != latest.as_ref(), id.clone()))
            .fold((Vec::new(), Vec::new()), |(mut o, mut k), (drop, id)| {
                if drop {
                    o.push(id)
                } else {
                    k.push(id)
                }
                (o, k)
            });
        for id in &old {
            let p = out_dir.join("runs").join(id);
            std::fs::remove_dir_all(&p)
                .with_context(|| format!("cannot remove {}", p.display()))?;
        }
        let used = used_worktrees(&out_dir, &kept);
        let mut worktrees = 0;
        if let Ok(rd) = std::fs::read_dir(out_dir.join("work")) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() && e.file_name().to_string_lossy().contains('@') && !used.contains(&p)
                {
                    std::fs::remove_dir_all(&p)
                        .with_context(|| format!("cannot remove {}", p.display()))?;
                    worktrees += 1;
                }
            }
        }
        out.event(
            "cache_cleaned",
            json!({ "what": "runs", "removed": old.len(), "kept": kept.len(), "worktrees_removed": worktrees }),
        );
        out.result(&format!(
            "Removed {} and {} from {} (kept {})",
            super::count(old.len(), "old run"),
            super::count(worktrees, "unused worktree"),
            out_dir.display(),
            super::count(kept.len(), "run")
        ));
    }
    Ok(Code::Success)
}
