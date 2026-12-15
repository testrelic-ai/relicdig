// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! A loaded config with its sources resolved to local folders, and scanning.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rd_collect::ScannedSet;
use rd_config::{Backend, Config, FrontendMode, SourceSpec};
use rd_model::{FileRecord, SourceInfo, SourceKind, Tier};
use rd_scan::{ScanOptions, ScannedFile};

use crate::cli::Global;
use crate::exit::{Code, fail};
use crate::gitsrc::{self, Resolved};
use crate::output::Out;

pub struct Project {
    pub cfg: Config,
    /// Source name -> local folder (a Git source's worktree).
    pub source_dirs: BTreeMap<String, PathBuf>,
    /// `.relicdig` (or `--run-dir`).
    pub out_dir: PathBuf,
    /// The Git sources, as checked out.
    pub git: BTreeMap<String, Resolved>,
    /// Where gateways listen: loopback, unless `run --gateway-host` says otherwise.
    pub gateway_host: std::net::IpAddr,
}

pub struct ProjectScan {
    pub frontend: Vec<ScannedFile>,
    /// (backend name, files)
    pub backends: Vec<(String, Vec<ScannedFile>)>,
    pub skipped: Vec<(String, String)>,
    pub cache_hits: usize,
    pub elapsed: Duration,
    /// Lines for the scan summary: Next.js tier rules, files in two tiers.
    pub notes: Vec<String>,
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

    /// Each backend's scanned files as absolute paths, for the collectors
    /// (a bundled script counts when its source map names one of them).
    pub fn scanned_sets(&self, project: &Project) -> Result<HashMap<String, Arc<ScannedSet>>> {
        let mut out = HashMap::new();
        for b in &project.cfg.backends {
            let files = self
                .backends
                .iter()
                .find(|(n, _)| *n == b.name)
                .map(|(_, fs)| fs.as_slice())
                .unwrap_or_default();
            let mut paths = Vec::with_capacity(files.len());
            for f in files {
                paths.push(project.source_dir(&f.source)?.join(&f.path));
            }
            let source_dir = rd_config::normalize(project.source_dir(&b.source)?);
            out.insert(
                b.name.clone(),
                Arc::new(ScannedSet::new(
                    paths.into_iter().map(|p| rd_config::normalize(&p)),
                    &project.backend_root(b)?,
                    &source_dir,
                )),
            );
        }
        Ok(out)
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
    /// Git sources come from the last sync (`.relicdig/work/state.json`);
    /// nothing is fetched.
    pub fn load_optional(global: &Global) -> Result<Option<Project>> {
        match Project::load_offline(global) {
            Ok(p) => Ok(Some(p)),
            Err(e)
                if global.config.is_none()
                    && e.chain().any(|c| {
                        matches!(
                            c.downcast_ref::<rd_config::ConfigError>(),
                            Some(rd_config::ConfigError::NotFound { .. })
                        )
                    }) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    pub fn load_config(global: &Global) -> Result<(Config, PathBuf)> {
        let cwd = std::env::current_dir().context("cannot read the current folder")?;
        let lookup = |name: &str| std::env::var(name).ok();
        let cfg = rd_config::load(global.config.as_deref(), &cwd, &lookup)?;
        tracing::debug!(file = %cfg.file.display(), "config loaded");
        let out_dir = match &global.run_dir {
            Some(p) if p.is_absolute() => p.clone(),
            Some(p) => cwd.join(p),
            None => cfg.out_dir(),
        };
        Ok((cfg, out_dir))
    }

    /// Load the config and fetch every Git source (`refs` are `--ref
    /// SOURCE=REF` overrides).
    pub async fn load(global: &Global, out: &Out, refs: &[String]) -> Result<Project> {
        let (cfg, out_dir) = Project::load_config(global)?;
        let overrides = gitsrc::parse_refs(&cfg, refs)?;
        let git = gitsrc::sync_sources(&cfg, &out_dir, &overrides, out).await?;
        Project::build(cfg, out_dir, git)
    }

    /// Load the config; Git sources resolve to the worktrees of the last sync.
    pub fn load_offline(global: &Global) -> Result<Project> {
        let (cfg, out_dir) = Project::load_config(global)?;
        let git = gitsrc::load_state(&out_dir, &cfg);
        Project::build(cfg, out_dir, git)
    }

    fn build(cfg: Config, out_dir: PathBuf, git: BTreeMap<String, Resolved>) -> Result<Project> {
        let mut source_dirs = BTreeMap::new();
        for s in &cfg.sources {
            match &s.spec {
                SourceSpec::Local { path } => {
                    source_dirs.insert(s.name.clone(), path.clone());
                }
                SourceSpec::Git(_) => {
                    if let Some(r) = git.get(&s.name) {
                        source_dirs.insert(s.name.clone(), r.dir.clone());
                    }
                }
            }
        }
        let project = Project {
            cfg,
            source_dirs,
            out_dir,
            git,
            gateway_host: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        };
        project.check_git_roots()?;
        Ok(project)
    }

    /// The config's checks that need the files, for roots in Git sources
    /// (rd-config can only check local folders).
    fn check_git_roots(&self) -> Result<()> {
        let mut problems = Vec::new();
        let mut check = |key: &str, source: &str, rel: &str, file: bool| {
            let Some(r) = self.git.get(source) else {
                return;
            };
            let p = rd_config::normalize(&r.dir.join(rel));
            let ok = if file { p.is_file() } else { p.is_dir() };
            if !ok {
                problems.push(format!(
                    "  {key}: `{rel}` does not exist in source `{source}` ({} {} at {})",
                    r.provider,
                    r.repo,
                    &r.commit[..12.min(r.commit.len())]
                ));
            }
        };
        if let Some(f) = &self.cfg.frontend {
            check("frontend.root", &f.source, &f.root, false);
            if f.mode == FrontendMode::Serve && f.docker.is_none() {
                check(
                    "frontend.serve",
                    &f.source,
                    &format!("{}/{}", f.serve_dir, f.index),
                    true,
                );
            }
        }
        for (i, b) in self.cfg.backends.iter().enumerate() {
            check(&format!("backend[{i}].root"), &b.source, &b.root, false);
            if let Some(e) = &b.entry {
                check(&format!("backend[{i}].entry"), &b.source, e, true);
            }
        }
        check("e2e.root", &self.cfg.e2e.source, &self.cfg.e2e.root, false);
        if problems.is_empty() {
            return Ok(());
        }
        Err(fail(
            Code::Usage,
            format!(
                "{} points at folders a Git source does not have:\n{}\n  fix: roots are relative to the source (its `path:` subfolder, if set); check them in the repository at that commit",
                self.cfg.file.display(),
                problems.join("\n")
            ),
        ))
    }

    pub fn source_dir(&self, name: &str) -> Result<&Path> {
        self.source_dirs
            .get(name)
            .map(PathBuf::as_path)
            .ok_or_else(|| {
                let git = self
                    .cfg
                    .sources
                    .iter()
                    .any(|s| s.name == name && matches!(s.spec, SourceSpec::Git(_)));
                if git {
                    fail(
                        Code::Usage,
                        format!("Git source `{name}` is not checked out yet; run `relicdig sources sync`"),
                    )
                } else {
                    fail(Code::Usage, format!("source `{name}` is not resolved"))
                }
            })
    }

    pub fn frontend_root(&self) -> Result<Option<PathBuf>> {
        match &self.cfg.frontend {
            Some(f) => Ok(Some(rd_config::normalize(
                &self.source_dir(&f.source)?.join(&f.root),
            ))),
            None => Ok(None),
        }
    }

    pub fn backend_root(&self, b: &Backend) -> Result<PathBuf> {
        Ok(rd_config::normalize(
            &self.source_dir(&b.source)?.join(&b.root),
        ))
    }

    pub fn e2e_root(&self) -> Result<PathBuf> {
        Ok(rd_config::normalize(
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
                SourceSpec::Git(g) => {
                    let r = self.git.get(&s.name);
                    let kind = gitsrc::kind_of(g.provider);
                    SourceInfo {
                        name: s.name.clone(),
                        kind: SourceKind::Git,
                        // The worktree: reports read the code from here.
                        path: r.map(|r| r.dir.display().to_string()),
                        provider: Some(g.provider.as_str().into()),
                        host: Some(gitsrc::host_or_default(kind, g.host.as_deref())),
                        repo: Some(g.repo.clone()),
                        git_ref: r.and_then(|r| r.git_ref.clone()).or(g.git_ref.clone()),
                        commit: r.map(|r| r.commit.clone()),
                    }
                }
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
            let out = rd_scan::scan_dir(&ScanOptions {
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
            let out = rd_scan::scan_dir(&ScanOptions {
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
        let mut notes = Vec::new();
        self.apply_next_tiers(&mut frontend, &mut backends, &mut notes)?;
        scope_shared_files(&frontend, &mut backends, &mut notes);
        Ok(ProjectScan {
            frontend,
            backends,
            skipped,
            cache_hits,
            elapsed: started.elapsed(),
            notes,
        })
    }

    /// The Next.js project folder (where `next.config.*` is) when the
    /// frontend is a Next.js app (`frontend.framework`).
    pub fn next_dir(&self) -> Result<Option<PathBuf>> {
        let Some(f) = &self.cfg.frontend else {
            return Ok(None);
        };
        let source_dir = self.source_dir(&f.source)?;
        Ok(f.next_config(source_dir)
            .and_then(|p| p.parent().map(Path::to_path_buf)))
    }

    /// Next.js: server-only files leave the frontend, and `'use client'`
    /// files leave the backend that is the frontend's dev server.
    fn apply_next_tiers(
        &self,
        frontend: &mut Vec<ScannedFile>,
        backends: &mut [(String, Vec<ScannedFile>)],
        notes: &mut Vec<String>,
    ) -> Result<()> {
        let Some(next_dir) = self.next_dir()? else {
            return Ok(());
        };
        // The file's path in the Next.js folder; None outside it.
        let rel = |f: &ScannedFile| -> Option<String> {
            let abs = self
                .source_dirs
                .get(&f.source)
                .map(|d| rd_config::normalize(&d.join(&f.path)))?;
            abs.strip_prefix(&next_dir)
                .ok()
                .map(|r| r.to_string_lossy().replace('\\', "/"))
        };
        let before = frontend.len();
        frontend.retain(|f| !crate::nextjs::server_only(f, rel(f).as_deref()));
        let left = before - frontend.len();
        if left > 0 {
            notes.push(format!(
                "Next.js: {} left out of the frontend",
                super_count(left, "server-only file")
            ));
        }
        let linked = self
            .cfg
            .frontend
            .as_ref()
            .and_then(|f| f.proxy.as_ref())
            .and_then(|p| p.backend.clone());
        if let Some(name) = linked {
            if let Some((_, files)) = backends.iter_mut().find(|(n, _)| *n == name) {
                let before = files.len();
                files.retain(|f| !crate::nextjs::client_only(f));
                let left = before - files.len();
                if left > 0 {
                    notes.push(format!(
                        "Next.js: {} left out of backend `{name}`",
                        super_count(left, "'use client' file")
                    ));
                }
            }
        }
        Ok(())
    }
}

fn super_count(n: usize, what: &str) -> String {
    crate::commands::count(n, what)
}

/// A backend that reports a (source, path) the frontend or an earlier
/// backend reports too gets its own IDs for it (scope `backend:<name>`), so
/// the two copies count apart. The first role keeps the plain IDs.
fn scope_shared_files(
    frontend: &[ScannedFile],
    backends: &mut [(String, Vec<ScannedFile>)],
    notes: &mut Vec<String>,
) {
    let mut seen: HashSet<(String, String)> = frontend
        .iter()
        .map(|f| (f.source.clone(), f.path.clone()))
        .collect();
    for (name, files) in backends.iter_mut() {
        let scope = format!("backend:{name}");
        let mut shared = 0;
        for f in files.iter_mut() {
            if !seen.insert((f.source.clone(), f.path.clone())) {
                f.rescope(&scope);
                shared += 1;
            }
        }
        if shared > 0 {
            notes.push(format!(
                "backend `{name}`: {} also in an earlier tier, counted apart with its own IDs",
                super_count(shared, "file")
            ));
        }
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
