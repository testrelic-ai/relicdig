// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! A loaded config with its sources resolved to local folders, and scanning.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rs_config::{Backend, Config, SourceSpec};
use rs_model::{FileRecord, SourceInfo, SourceKind, Tier};
use rs_scan::{ScanOptions, ScannedFile};

use crate::cli::Global;
use crate::exit::{Code, fail, not_yet};

pub struct Project {
    pub cfg: Config,
    /// Source name -> local folder.
    pub source_dirs: BTreeMap<String, PathBuf>,
    /// `.relicstratum` (or `--run-dir`).
    pub out_dir: PathBuf,
}

pub struct ProjectScan {
    pub frontend: Vec<ScannedFile>,
    /// (backend name, files)
    pub backends: Vec<(String, Vec<ScannedFile>)>,
    pub skipped: Vec<(String, String)>,
    pub cache_hits: usize,
    pub elapsed: Duration,
}

impl ProjectScan {
    pub fn frontend_blocks(&self) -> usize {
        self.frontend.iter().map(|f| f.blocks.len()).sum()
    }

    pub fn backend_blocks(&self) -> usize {
        self.backends
            .iter()
            .flat_map(|(_, fs)| fs)
            .map(|f| f.blocks.len())
            .sum()
    }

    pub fn backend_files(&self) -> usize {
        self.backends.iter().map(|(_, fs)| fs.len()).sum()
    }

    /// Records for `results.json`, frontend first.
    pub fn records(&self) -> Vec<FileRecord> {
        let mut v: Vec<FileRecord> = self
            .frontend
            .iter()
            .map(|f| f.to_record(Tier::Frontend, None))
            .collect();
        for (name, files) in &self.backends {
            v.extend(
                files
                    .iter()
                    .map(|f| f.to_record(Tier::Backend, Some(name.clone()))),
            );
        }
        v
    }

    /// Every scanned file with its tier.
    pub fn all(&self) -> impl Iterator<Item = (Tier, &ScannedFile)> {
        self.frontend.iter().map(|f| (Tier::Frontend, f)).chain(
            self.backends
                .iter()
                .flat_map(|(_, fs)| fs.iter().map(|f| (Tier::Backend, f))),
        )
    }
}

impl Project {
    /// For commands that also work from a run folder alone (`report`,
    /// `suggest`): `None` when there is no config at all, but an error when a
    /// config exists (or `-c` names one) and does not load.
    pub fn load_optional(global: &Global) -> Result<Option<Project>> {
        match Project::load(global) {
            Ok(p) => Ok(Some(p)),
            Err(e)
                if global.config.is_none()
                    && e.chain().any(|c| {
                        matches!(
                            c.downcast_ref::<rs_config::ConfigError>(),
                            Some(rs_config::ConfigError::NotFound { .. })
                        )
                    }) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    pub fn load(global: &Global) -> Result<Project> {
        let cwd = std::env::current_dir().context("cannot read the current folder")?;
        let lookup = |name: &str| std::env::var(name).ok();
        let cfg = rs_config::load(global.config.as_deref(), &cwd, &lookup)?;
        tracing::debug!(file = %cfg.file.display(), "config loaded");
        let mut source_dirs = BTreeMap::new();
        for s in &cfg.sources {
            match &s.spec {
                SourceSpec::Local { path } => {
                    source_dirs.insert(s.name.clone(), path.clone());
                }
                SourceSpec::Git(g) => {
                    return Err(not_yet(
                        &format!(
                            "Git source `{}` ({} {})",
                            s.name,
                            g.provider.as_str(),
                            g.repo
                        ),
                        "M6 (cloud Git)",
                    ));
                }
            }
        }
        let out_dir = match &global.run_dir {
            Some(p) if p.is_absolute() => p.clone(),
            Some(p) => cwd.join(p),
            None => cfg.out_dir(),
        };
        Ok(Project {
            cfg,
            source_dirs,
            out_dir,
        })
    }

    pub fn source_dir(&self, name: &str) -> Result<&Path> {
        self.source_dirs
            .get(name)
            .map(PathBuf::as_path)
            .ok_or_else(|| fail(Code::Usage, format!("source `{name}` is not resolved")))
    }

    pub fn frontend_root(&self) -> Result<Option<PathBuf>> {
        match &self.cfg.frontend {
            Some(f) => Ok(Some(rs_config::normalize(
                &self.source_dir(&f.source)?.join(&f.root),
            ))),
            None => Ok(None),
        }
    }

    pub fn backend_root(&self, b: &Backend) -> Result<PathBuf> {
        Ok(rs_config::normalize(
            &self.source_dir(&b.source)?.join(&b.root),
        ))
    }

    pub fn e2e_root(&self) -> Result<PathBuf> {
        Ok(rs_config::normalize(
            &self
                .source_dir(&self.cfg.e2e.source)?
                .join(&self.cfg.e2e.root),
        ))
    }

    pub fn source_infos(&self) -> Vec<SourceInfo> {
        self.cfg
            .sources
            .iter()
            .map(|s| match &s.spec {
                SourceSpec::Local { path } => SourceInfo {
                    name: s.name.clone(),
                    kind: SourceKind::Local,
                    path: Some(path.display().to_string()),
                    provider: None,
                    host: None,
                    repo: None,
                    git_ref: None,
                    commit: None,
                },
                SourceSpec::Git(g) => SourceInfo {
                    name: s.name.clone(),
                    kind: SourceKind::Git,
                    path: None,
                    provider: Some(g.provider.as_str().into()),
                    host: g.host.clone(),
                    repo: Some(g.repo.clone()),
                    git_ref: g.git_ref.clone(),
                    commit: None,
                },
            })
            .collect()
    }

    /// Scan the frontend root and every backend root.
    pub fn scan(&self) -> Result<ProjectScan> {
        let started = Instant::now();
        let e2e_root = self.e2e_root()?;
        let cache_dir = self.out_dir.join("cache").join("scan");
        let mut skipped = Vec::new();
        let mut cache_hits = 0;
        let mut frontend = Vec::new();
        if let (Some(f), Some(root)) = (&self.cfg.frontend, self.frontend_root()?) {
            let out = rs_scan::scan_dir(&ScanOptions {
                source: f.source.clone(),
                source_dir: self.source_dir(&f.source)?.to_path_buf(),
                root,
                include: self.cfg.include.clone(),
                exclude: self.cfg.exclude.clone(),
                skip_dirs: vec![e2e_root.clone(), self.out_dir.clone()],
                cache_dir: Some(cache_dir.clone()),
            })
            .context("scanning the frontend")?;
            frontend = out.files;
            skipped.extend(out.skipped);
            cache_hits += out.cache_hits;
        }
        let mut backends = Vec::new();
        for b in &self.cfg.backends {
            let out = rs_scan::scan_dir(&ScanOptions {
                source: b.source.clone(),
                source_dir: self.source_dir(&b.source)?.to_path_buf(),
                root: self.backend_root(b)?,
                include: self.cfg.include.clone(),
                exclude: self.cfg.exclude.clone(),
                skip_dirs: vec![e2e_root.clone(), self.out_dir.clone()],
                cache_dir: Some(cache_dir.clone()),
            })
            .with_context(|| format!("scanning backend `{}`", b.name))?;
            skipped.extend(out.skipped);
            cache_hits += out.cache_hits;
            backends.push((b.name.clone(), out.files));
        }
        Ok(ProjectScan {
            frontend,
            backends,
            skipped,
            cache_hits,
            elapsed: started.elapsed(),
        })
    }
}

/// Count blocks by kind, e.g. `4 functions, 2 callbacks, 4 branches`.
pub fn kinds_summary(files: &[&ScannedFile]) -> String {
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for f in files {
        for b in &f.blocks {
            *counts.entry(b.kind.as_str()).or_default() += 1;
        }
    }
    let order = ["function", "method", "callback", "branch"];
    order
        .iter()
        .filter_map(|k| {
            let plural = if *k == "branch" { "es" } else { "s" };
            counts
                .get(k)
                .map(|n| format!("{n} {k}{}", if *n == 1 { "" } else { plural }))
        })
        .collect::<Vec<_>>()
        .join(", ")
}
