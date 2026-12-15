// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Source maps of bundled server scripts (Next.js `next dev` and `next
//! start`, webpack `eval` modules): which scanned files a script V8 ran was
//! built from.
//!
//! A script is kept when its map has a source that is a scanned file of the
//! backend. The map comes from `Debugger.scriptParsed`'s `sourceMapURL`: a
//! `data:` URL, or a file next to the script (Turbopack writes index maps
//! with `sections`, flattened by rd-srcmap). Maps are loaded once per map
//! file (and per script for inline maps), not once per test.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use rd_srcmap::{SourceMap, SourceRef, classify_source};

use crate::node::{key, url_to_path};

/// The scanned files of one backend, for deciding which map sources count.
#[derive(Debug, Clone, Default)]
pub struct ScannedSet {
    files: HashSet<String>,
    /// Folders a project-relative source (`webpack://app/./x`,
    /// `turbopack:///[project]/x`) is joined to: the backend root, then each
    /// folder above it up to the source folder.
    dirs: Vec<PathBuf>,
}

impl ScannedSet {
    /// `files` are absolute paths; `root` is the backend root and
    /// `source_dir` its source's folder.
    pub fn new(files: impl IntoIterator<Item = PathBuf>, root: &Path, source_dir: &Path) -> Self {
        let mut dirs = vec![root.to_path_buf()];
        let mut d = root.to_path_buf();
        while d != source_dir && d.starts_with(source_dir) && d.pop() {
            dirs.push(d.clone());
        }
        ScannedSet {
            files: files.into_iter().map(|p| key(&p)).collect(),
            dirs,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn contains(&self, p: &Path) -> bool {
        self.files.contains(&key(p))
    }

    fn project_relative(&self, rest: &str) -> Option<PathBuf> {
        self.dirs
            .iter()
            .map(|d| normalize(&d.join(rest)))
            .find(|p| self.contains(p))
    }
}

/// Lexically clean `a/./b/../c`.
fn normalize(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// A script's source map and the scanned file each of its sources is.
pub struct ScriptMap {
    /// Where the map came from: its file, or `inline`.
    pub origin: String,
    pub map: SourceMap,
    /// Parallel to `map.sources`: the scanned file a source is, if any.
    pub files: Vec<Option<PathBuf>>,
}

impl std::fmt::Debug for ScriptMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptMap")
            .field("origin", &self.origin)
            .field("files", &self.files)
            .finish()
    }
}

impl PartialEq for ScriptMap {
    fn eq(&self, other: &Self) -> bool {
        self.origin == other.origin && self.files == other.files
    }
}

impl Eq for ScriptMap {}

impl ScriptMap {
    /// Source indexes per scanned file.
    pub fn by_file(&self) -> Vec<(&Path, Vec<usize>)> {
        let mut out: Vec<(&Path, Vec<usize>)> = Vec::new();
        for (i, f) in self.files.iter().enumerate() {
            let Some(f) = f else { continue };
            match out.iter_mut().find(|(p, _)| key(p) == key(f)) {
                Some((_, v)) => v.push(i),
                None => out.push((f.as_path(), vec![i])),
            }
        }
        out
    }
}

/// How paths as the backend sees them become paths on this machine (the
/// same for a local process; through `path_map` for a container).
pub struct Paths<'a> {
    /// The local file of a script URL (`file://…` or an absolute path).
    pub script: &'a (dyn Fn(&str) -> Option<PathBuf> + Sync),
    /// The local file of an absolute path from a map (`C:/…` or `/…`).
    pub absolute: &'a (dyn Fn(&str) -> Option<PathBuf> + Sync),
}

impl Paths<'static> {
    /// A process on this machine.
    pub fn local() -> Paths<'static> {
        fn script(url: &str) -> Option<PathBuf> {
            url_to_path(url)
        }
        fn absolute(p: &str) -> Option<PathBuf> {
            Some(PathBuf::from(p))
        }
        Paths {
            script: &script,
            absolute: &absolute,
        }
    }
}

/// True for scripts that cannot be the app's bundle: dependencies, Node's
/// own modules, and React's dev-only `about://React/…` scripts.
pub fn foreign_script(url: &str) -> bool {
    url.is_empty()
        || url.starts_with("node:")
        || url.starts_with("about:")
        || url.replace('\\', "/").contains("/node_modules/")
}

/// Maps loaded during the run.
#[derive(Default)]
pub struct MapCache {
    /// External map files, by (path, length, modified time).
    files: HashMap<(String, u64, Option<SystemTime>), Option<Arc<ScriptMap>>>,
    /// Per script ID (inline maps, and the external map a script points at).
    scripts: HashMap<String, Option<Arc<ScriptMap>>>,
}

impl MapCache {
    /// Script IDs restart with the process; map files stay valid.
    pub fn forget_scripts(&mut self) {
        self.scripts.clear();
    }

    /// The map of script `id` (URL `url`, `sourceMapURL` `map_url`) when one
    /// of its sources is a scanned file.
    pub fn script_map(
        &mut self,
        id: &str,
        url: &str,
        map_url: &str,
        files: &ScannedSet,
        paths: &Paths<'_>,
    ) -> Option<Arc<ScriptMap>> {
        if let Some(m) = self.scripts.get(id) {
            return m.clone();
        }
        let m = self.load(url, map_url, files, paths);
        self.scripts.insert(id.to_string(), m.clone());
        m
    }

    fn load(
        &mut self,
        url: &str,
        map_url: &str,
        files: &ScannedSet,
        paths: &Paths<'_>,
    ) -> Option<Arc<ScriptMap>> {
        let script_file = (paths.script)(url);
        if map_url.starts_with("data:") {
            let map = SourceMap::parse(&rd_srcmap::data_url(map_url)?)?;
            let dir = script_file.as_deref().and_then(Path::parent);
            return build("inline".into(), map, dir, files, paths);
        }
        let file = map_file(script_file.as_deref(), map_url, paths)?;
        let meta = std::fs::metadata(&file).ok()?;
        let k = (key(&file), meta.len(), meta.modified().ok());
        if let Some(m) = self.files.get(&k) {
            return m.clone();
        }
        let m = std::fs::read(&file)
            .ok()
            .and_then(|bytes| SourceMap::parse(&bytes))
            .and_then(|map| build(file.display().to_string(), map, file.parent(), files, paths));
        if m.is_none() {
            tracing::debug!(map = %file.display(), "no scanned file in this source map");
        }
        self.files.insert(k, m.clone());
        m
    }
}

/// The local file a `sourceMappingURL` that is not a `data:` URL names.
fn map_file(script_file: Option<&Path>, map_url: &str, paths: &Paths<'_>) -> Option<PathBuf> {
    let u = map_url.trim();
    if u.contains("://") {
        return u
            .starts_with("file://")
            .then(|| (paths.script)(u))
            .flatten();
    }
    let decoded = rd_srcmap::percent_decode(u.split(['?', '#']).next().unwrap_or_default());
    let b = decoded.as_bytes();
    if decoded.starts_with('/') || (b.len() > 2 && b[1] == b':') {
        return (paths.absolute)(&decoded);
    }
    Some(normalize(&script_file?.parent()?.join(decoded)))
}

/// Resolve each source; None when none of them is a scanned file.
fn build(
    origin: String,
    map: SourceMap,
    dir: Option<&Path>,
    files: &ScannedSet,
    paths: &Paths<'_>,
) -> Option<Arc<ScriptMap>> {
    let resolved: Vec<Option<PathBuf>> = (0..map.sources.len())
        .map(|i| resolve(&map, i, dir, files, paths))
        .collect();
    resolved.iter().any(Option::is_some).then(|| {
        Arc::new(ScriptMap {
            origin,
            map,
            files: resolved,
        })
    })
}

/// The scanned file source `i` of `map` is, if any. `dir` is the folder of
/// the map (or of the script, for an inline map).
fn resolve(
    map: &SourceMap,
    i: usize,
    dir: Option<&Path>,
    files: &ScannedSet,
    paths: &Paths<'_>,
) -> Option<PathBuf> {
    if map.is_ignored(i) {
        return None;
    }
    let s = map.source_path(i)?;
    // Next.js: a client component's server-side stand-in, not a file.
    if s.contains("__nextjs-internal-proxy") {
        return None;
    }
    let p = match classify_source(&s) {
        SourceRef::File(p) | SourceRef::Absolute(p) => (paths.absolute)(&p).map(|p| normalize(&p)),
        SourceRef::Relative(r) => {
            let r = rd_srcmap::percent_decode(r.split(['?', '#']).next().unwrap_or_default());
            dir.map(|d| normalize(&d.join(r)))
        }
        SourceRef::ProjectRelative(rest) => files.project_relative(&rest),
        SourceRef::Foreign => None,
    }?;
    files.contains(&p).then_some(p)
}

#[cfg(test)]
mod tests;
