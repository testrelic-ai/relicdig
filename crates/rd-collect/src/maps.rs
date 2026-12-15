// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Source maps of bundled server scripts (Next.js `next dev` and `next
//! start`, webpack `eval` modules): which scanned files a script V8 ran was
//! built from.
//!
//! A script is kept when its map has a source that is a scanned file of the
//! backend. The map comes from `Debugger.scriptParsed`'s `sourceMapURL`: a
//! `data:` URL, or a file next to the script (Turbopack writes index maps
//! with `sections`, flattened by rd-srcmap). Maps are read and parsed on
//! tokio's blocking threads, once per map file (and per script for inline
//! maps), not once per test. The cache keeps the newest read of each map
//! file and the maps of the scripts V8 still reports, so a long `next dev`
//! session that rewrites its maps does not grow it.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
    /// Which map this is, for caches built from it: its file, or `inline:`
    /// and the script's URL.
    pub key: String,
    /// Changes when the map does (a map file's length and time, an inline
    /// map's text); equal for equal maps, also across workers.
    pub stamp: u64,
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
    /// External map files by path: the newest read (its stamp) and its map.
    files: HashMap<String, (u64, Option<Arc<ScriptMap>>)>,
    /// Per script ID (inline maps, and the external map a script points at).
    /// A script keeps the map it was built with, even after its file changed.
    scripts: HashMap<String, Option<Arc<ScriptMap>>>,
}

/// What reading a map file found.
enum Read {
    /// The file has the stamp of the cached read.
    Same,
    /// A new stamp, and the map (None when it does not parse).
    New(u64, Option<Box<SourceMap>>),
}

impl MapCache {
    /// Script IDs restart with the process; map files stay valid.
    pub fn forget_scripts(&mut self) {
        self.scripts.clear();
    }

    /// Keep only the scripts in `live` (those V8 still reports).
    pub fn retain_scripts(&mut self, live: &HashSet<String>) {
        self.scripts.retain(|id, _| live.contains(id));
    }

    /// Number of map files and of scripts held.
    #[cfg(test)]
    pub(crate) fn held(&self) -> (usize, usize) {
        (self.files.len(), self.scripts.len())
    }

    /// The map of script `id` (URL `url`, `sourceMapURL` `map_url`) when one
    /// of its sources is a scanned file.
    pub async fn script_map(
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
        let m = self.load(url, map_url, files, paths).await;
        self.scripts.insert(id.to_string(), m.clone());
        m
    }

    async fn load(
        &mut self,
        url: &str,
        map_url: &str,
        files: &ScannedSet,
        paths: &Paths<'_>,
    ) -> Option<Arc<ScriptMap>> {
        let script_file = (paths.script)(url);
        if map_url.starts_with("data:") {
            let data = map_url.to_string();
            let map = blocking(move || SourceMap::parse(&rd_srcmap::data_url(&data)?)).await?;
            let dir = script_file.as_deref().and_then(Path::parent);
            let id = (format!("inline:{url}"), hash(map_url));
            return build("inline".into(), id, map, dir, files, paths);
        }
        let file = map_file(script_file.as_deref(), map_url, paths)?;
        let k = key(&file);
        let known = self.files.get(&k).map(|(stamp, _)| *stamp);
        let path = file.clone();
        match blocking(move || read_map(&path, known)).await? {
            Read::Same => self.files.get(&k).and_then(|(_, m)| m.clone()),
            Read::New(stamp, map) => {
                let m = map.and_then(|map| {
                    let origin = file.display().to_string();
                    build(
                        origin,
                        (k.clone(), stamp),
                        *map,
                        file.parent(),
                        files,
                        paths,
                    )
                });
                if m.is_none() {
                    tracing::debug!(map = %file.display(), "no scanned file in this source map");
                }
                // The newest read replaces an older one of the same file.
                self.files.insert(k, (stamp, m.clone()));
                m
            }
        }
    }
}

/// Run blocking work (file reads, map parsing) off the async threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Option<T> + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(f).await.ok().flatten()
}

/// Read and parse the map file at `path` unless its stamp is `known`. None
/// when it cannot be read.
fn read_map(path: &Path, known: Option<u64>) -> Option<Read> {
    let meta = std::fs::metadata(path).ok()?;
    let stamp = hash(&(meta.len(), meta.modified().ok()));
    if known == Some(stamp) {
        return Some(Read::Same);
    }
    let bytes = std::fs::read(path).ok()?;
    Some(Read::New(stamp, SourceMap::parse(&bytes).map(Box::new)))
}

fn hash<T: Hash + ?Sized>(v: &T) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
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

/// Resolve each source; None when none of them is a scanned file. `id` is
/// the map's key and stamp.
fn build(
    origin: String,
    id: (String, u64),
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
            key: id.0,
            stamp: id.1,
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
