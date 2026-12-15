// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Walks a root folder and scans every code file in parallel, caching results
//! by content hash.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use globset::{Glob, GlobSet, GlobSetBuilder};
use rayon::prelude::*;

use crate::{Lang, SCANNER_VERSION, ScanError, ScannedFile, scan_source};

/// Excluded by default, matched against the path relative to the scanned root.
pub const DEFAULT_EXCLUDES: &[&str] = &[
    "**/node_modules/**",
    "**/dist/**",
    "**/build/**",
    "**/.next/**",
    "**/coverage/**",
    "**/*.min.js",
    "**/*.d.ts",
    "**/*.spec.*",
    "**/*.test.*",
    "**/__tests__/**",
    "**/.relicdig/**",
    // .NET build output and generated C#.
    "**/bin/**/*.cs",
    "**/obj/**/*.cs",
    "**/*.Designer.cs",
    "**/*.g.cs",
    "**/*.g.i.cs",
];

/// Folder names never descended into below the root.
const PRUNE: &[&str] = &[
    "node_modules",
    ".git",
    "dist",
    "build",
    ".next",
    "coverage",
    "__tests__",
    ".relicdig",
];

#[derive(Debug, Clone)]
pub struct ScanOptions {
    /// Source name, part of every block ID.
    pub source: String,
    /// The source's root folder; file paths are relative to it.
    pub source_dir: PathBuf,
    /// The folder to scan.
    pub root: PathBuf,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    /// Folders to skip entirely (the e2e root).
    pub skip_dirs: Vec<PathBuf>,
    pub cache_dir: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub struct ScanOutput {
    pub files: Vec<ScannedFile>,
    /// Files that could not be scanned, with the reason.
    pub skipped: Vec<(String, String)>,
    pub cache_hits: usize,
}

/// `path` relative to `base`, with `/` separators.
pub fn rel_path(base: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(base).unwrap_or(path);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn globset(patterns: &[String]) -> Result<GlobSet, String> {
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        b.add(Glob::new(p).map_err(|e| format!("invalid glob `{p}`: {e}"))?);
        // `foo/**` should also match `foo` itself, and a bare `*.js` anywhere.
        if !p.contains('/') {
            b.add(Glob::new(&format!("**/{p}")).map_err(|e| format!("invalid glob `{p}`: {e}"))?);
        }
    }
    b.build().map_err(|e| e.to_string())
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let a = dunce_like(a);
    let b = dunce_like(b);
    a == b
}

fn dunce_like(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/');
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s.to_string()
    }
}

/// Scan every code file under `opts.root`.
pub fn scan_dir(opts: &ScanOptions) -> Result<ScanOutput, ScanError> {
    let mut excludes: Vec<String> = DEFAULT_EXCLUDES.iter().map(|s| s.to_string()).collect();
    excludes.extend(opts.exclude.iter().cloned());
    let exclude = globset(&excludes).map_err(ScanError::Parse)?;
    let include = if opts.include.is_empty() {
        None
    } else {
        Some(globset(&opts.include).map_err(ScanError::Parse)?)
    };

    let skip: Vec<PathBuf> = opts.skip_dirs.clone();
    let root = opts.root.clone();
    let walker = ignore::WalkBuilder::new(&opts.root)
        .require_git(false)
        .git_global(false)
        .filter_entry(move |e| {
            if e.depth() == 0 {
                return true;
            }
            if e.file_type().is_some_and(|t| t.is_dir()) {
                if e.file_name().to_str().is_some_and(|n| PRUNE.contains(&n)) {
                    return false;
                }
                if skip.iter().any(|s| same_dir(s, e.path())) {
                    return false;
                }
            }
            true
        })
        .build();

    let mut paths = Vec::new();
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.into_path();
        if Lang::from_path(&path).is_none() {
            continue;
        }
        let rel_root = rel_path(&root, &path);
        let rel_source = rel_path(&opts.source_dir, &path);
        if exclude.is_match(&rel_root) || exclude.is_match(&rel_source) {
            continue;
        }
        if let Some(inc) = &include {
            if !(inc.is_match(&rel_root) || inc.is_match(&rel_source)) {
                continue;
            }
        }
        paths.push(path);
    }
    paths.sort();

    let pool = rayon::ThreadPoolBuilder::new()
        .stack_size(16 << 20)
        .build()
        .map_err(|e| ScanError::Parse(e.to_string()))?;
    let packs = opts
        .cache_dir
        .as_ref()
        .map(|d| Packs::new(d, &opts.source, &root));
    let cached: Vec<HashMap<String, ScannedFile>> = match &packs {
        Some(p) => pool.install(|| p.load()),
        None => Vec::new(),
    };
    let results: Vec<Result<Scanned, (String, String)>> = pool.install(|| {
        paths
            .par_iter()
            .map(|path| scan_one(opts, path, &cached))
            .collect()
    });

    let mut out = ScanOutput::default();
    let mut fresh: Vec<HashMap<String, ScannedFile>> = vec![HashMap::new(); SHARDS];
    for r in results {
        match r {
            Ok((f, hit, key)) => {
                out.cache_hits += usize::from(hit);
                if packs.is_some() {
                    fresh[shard(&key)].insert(key, f.clone());
                }
                out.files.push(f);
            }
            Err(skipped) => out.skipped.push(skipped),
        }
    }
    // Rewrite only the shards whose entries changed (new, edited or removed files).
    if let Some(p) = &packs {
        pool.install(|| p.store(&cached, &fresh));
    }
    Ok(out)
}

/// The scan cache: per scanned root, a few shard files mapping a content key
/// to its scan. A file per source file made a cold scan of a large tree spend
/// most of its time creating small files (and, on Windows, having each one
/// scanned by an antivirus).
const SHARDS: usize = 16;

fn shard(key: &str) -> usize {
    usize::from_str_radix(&key[..1], 16).unwrap_or(0) % SHARDS
}

struct Packs {
    dir: PathBuf,
    scope: String,
}

impl Packs {
    fn new(dir: &Path, source: &str, root: &Path) -> Packs {
        let scope = rd_model::sha12(&format!(
            "{SCANNER_VERSION}|{source}|{}",
            root.to_string_lossy().replace('\\', "/")
        ));
        Packs {
            dir: dir.to_path_buf(),
            scope,
        }
    }

    fn path(&self, i: usize) -> PathBuf {
        self.dir.join(format!("pack-{}-{i:x}.json", self.scope))
    }

    fn load(&self) -> Vec<HashMap<String, ScannedFile>> {
        (0..SHARDS)
            .into_par_iter()
            .map(|i| {
                std::fs::read(self.path(i))
                    .ok()
                    .and_then(|d| serde_json::from_slice(&d).ok())
                    .unwrap_or_default()
            })
            .collect()
    }

    fn store(&self, old: &[HashMap<String, ScannedFile>], new: &[HashMap<String, ScannedFile>]) {
        let _ = std::fs::create_dir_all(&self.dir);
        (0..SHARDS).into_par_iter().for_each(|i| {
            let before = old.get(i);
            let same = before.is_some_and(|b| {
                b.len() == new[i].len() && new[i].keys().all(|k| b.contains_key(k))
            });
            if same || (before.is_none_or(|b| b.is_empty()) && new[i].is_empty()) {
                return;
            }
            let path = self.path(i);
            if let Ok(data) = serde_json::to_vec(&new[i]) {
                let tmp = path.with_extension(format!("tmp{}", std::process::id()));
                if std::fs::write(&tmp, data).is_ok() {
                    let _ = std::fs::rename(&tmp, &path);
                }
            }
        });
    }
}

/// A scanned file, whether it came from the cache, and its cache key.
type Scanned = (ScannedFile, bool, String);

fn scan_one(
    opts: &ScanOptions,
    path: &Path,
    cached: &[HashMap<String, ScannedFile>],
) -> Result<Scanned, (String, String)> {
    let rel = rel_path(&opts.source_dir, path);
    let lang =
        Lang::from_path(path).ok_or_else(|| (rel.clone(), "unknown language".to_string()))?;
    let bytes = std::fs::read(path).map_err(|e| (rel.clone(), e.to_string()))?;
    let text = String::from_utf8(bytes).map_err(|_| (rel.clone(), "not UTF-8".to_string()))?;
    let key = rd_model::sha256_hex(format!(
        "{SCANNER_VERSION}|{}|{rel}|{}|{text}",
        opts.source,
        lang.as_str()
    ));
    if let Some(f) = cached.get(shard(&key)).and_then(|m| m.get(&key)) {
        return Ok((f.clone(), true, key));
    }
    let file =
        scan_source(&opts.source, &rel, lang, &text).map_err(|e| (rel.clone(), e.to_string()))?;
    Ok((file, false, key))
}
