// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Container paths to repository paths and back.
//!
//! V8 reports script URLs such as `file:///app/src/routes.js` and coverage.py
//! reports `/app/src/routes.py`. A [`PathMap`] rewrites the longest matching
//! container prefix to a folder on the host before correlation.

use std::path::{Component, Path, PathBuf};

/// Container prefix (absolute, POSIX) to host folder; the longest prefix wins.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathMap {
    entries: Vec<(String, PathBuf)>,
}

/// Lexically clean an absolute POSIX path: no `.`, `..`, doubled or trailing `/`.
pub fn clean_posix(p: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format!("/{}", parts.join("/"))
}

/// The path a `file://` URL (or a plain absolute POSIX path) names inside a
/// container, percent-decoded. `None` for `node:` and other URLs.
pub fn container_path(url: &str) -> Option<String> {
    let raw = if let Some(rest) = url.strip_prefix("file://") {
        // `file:///app/x.js`; a host part (`file://host/x`) is not a local file.
        if !rest.starts_with('/') {
            return None;
        }
        let rest = rest.split(['?', '#']).next().unwrap_or(rest);
        percent_decode(rest)?
    } else if url.starts_with('/') {
        url.to_string()
    } else {
        return None;
    };
    Some(clean_posix(&raw))
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Comparable form of a host path: forward slashes, no `\\?\`, and lower case
/// on Windows, where paths are case-insensitive.
fn host_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.strip_prefix("//?/").unwrap_or(&s).to_string();
    let s = s.trim_end_matches('/').to_string();
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

/// `rest` (POSIX segments) joined onto a host folder.
fn join_host(dir: &Path, rest: &str) -> PathBuf {
    let mut out = dir.to_path_buf();
    for seg in rest.split('/').filter(|s| !s.is_empty()) {
        out.push(seg);
    }
    out
}

impl PathMap {
    pub fn new() -> PathMap {
        PathMap::default()
    }

    /// Add `container` (absolute) -> `host`. A later entry for the same
    /// container prefix replaces the earlier one.
    pub fn insert(&mut self, container: &str, host: PathBuf) {
        let c = clean_posix(container);
        self.entries.retain(|(k, _)| *k != c);
        self.entries.push((c, host));
        // Longest container prefix first, so `to_host` takes the first match.
        self.entries
            .sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[(String, PathBuf)] {
        &self.entries
    }

    /// The host file for a container path, by the longest matching prefix.
    pub fn to_host(&self, container: &str) -> Option<PathBuf> {
        let c = clean_posix(container);
        for (prefix, host) in &self.entries {
            if prefix == "/" {
                return Some(join_host(host, &c));
            }
            if c == *prefix {
                return Some(host.clone());
            }
            if let Some(rest) = c.strip_prefix(prefix.as_str()) {
                if rest.starts_with('/') {
                    return Some(join_host(host, rest));
                }
            }
        }
        None
    }

    /// The container path of a host file: the entry whose host folder is the
    /// closest ancestor of `host` (ties: the longest container prefix).
    pub fn to_container(&self, host: &Path) -> Option<String> {
        let h = host_key(host);
        let mut best: Option<(usize, String)> = None;
        for (prefix, dir) in &self.entries {
            let d = host_key(dir);
            let rest = if h == d {
                Some("")
            } else {
                h.strip_prefix(&format!("{d}/"))
            };
            let Some(rest) = rest else { continue };
            // Keep the original case of the remainder.
            let original = host.to_string_lossy().replace('\\', "/");
            let original = original.trim_end_matches('/');
            let rest = &original[original.len() - rest.len()..];
            let candidate = if rest.is_empty() {
                prefix.clone()
            } else if prefix == "/" {
                format!("/{rest}")
            } else {
                format!("{prefix}/{rest}")
            };
            if best.as_ref().is_none_or(|(len, _)| d.len() > *len) {
                best = Some((d.len(), candidate));
            }
        }
        best.map(|(_, c)| clean_posix(&c))
    }
}

/// A host path with `..`/`.` removed, without touching the file system.
pub fn normalize_host(p: &Path) -> PathBuf {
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
