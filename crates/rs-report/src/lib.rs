// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! Reporters: HTML, JSON, LCOV, Cobertura and Markdown, all built from
//! `results.json` (plus source text for the HTML report).

pub mod cobertura;
pub mod html;
pub mod lcov;
pub mod markdown;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rs_model::{FileRecord, Results, TestResult, TestStatus, Tier};

#[derive(thiserror::Error, Debug)]
pub enum ReportError {
    #[error("I/O error writing {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot serialise the report: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, ReportError>;

/// Union view of one file over all tests.
#[derive(Debug, Default, Clone)]
pub struct FileUnion {
    /// line -> number of tests that hit it
    pub line_hits: BTreeMap<u32, u32>,
    /// code lines no test hit
    pub missed: BTreeSet<u32>,
    /// block id -> number of tests that hit it
    pub block_hits: HashMap<String, u32>,
}

/// Union over all tests, per file ID.
pub fn union(results: &Results) -> HashMap<String, FileUnion> {
    let mut out: HashMap<String, FileUnion> = HashMap::new();
    for f in &results.files {
        let u = out.entry(f.id.clone()).or_default();
        for l in &f.code_lines {
            u.missed.insert(*l);
        }
    }
    for t in &results.tests {
        for (fid, c) in &t.coverage {
            let u = out.entry(fid.clone()).or_default();
            for l in &c.lines_hit {
                *u.line_hits.entry(*l).or_default() += 1;
                u.missed.remove(l);
            }
            for l in &c.lines_miss {
                if !u.line_hits.contains_key(l) {
                    u.missed.insert(*l);
                }
            }
            for b in &c.blocks {
                *u.block_hits.entry(b.clone()).or_default() += 1;
            }
        }
    }
    out
}

/// Which tier a failed test most likely failed in, from what each tier did.
///
/// A 5xx or a request with no response points at the backend; a backend that
/// answered every request as designed (or was never called) points at the
/// frontend. This is a hint, shown as "points to".
pub fn failure_tier(results: &Results, t: &TestResult) -> &'static str {
    match t.status {
        TestStatus::InfraError => return "infrastructure",
        TestStatus::TimedOut if t.requests.iter().any(|r| r.status == 0) => return "backend",
        _ => {}
    }
    if t.requests.iter().any(|r| r.status >= 500 || r.status == 0) {
        return "backend";
    }
    let _ = results;
    "frontend"
}

/// Blocks no test reached, grouped by file, largest first.
pub fn gaps(results: &Results) -> Vec<(&FileRecord, Vec<&rs_model::Block>)> {
    let u = union(results);
    let mut out = Vec::new();
    for f in &results.files {
        let fu = u.get(&f.id);
        let mut missed: Vec<&rs_model::Block> = f
            .blocks
            .iter()
            .filter(|b| fu.is_none_or(|fu| !fu.block_hits.contains_key(&b.id)))
            .collect();
        if missed.is_empty() {
            continue;
        }
        missed.sort_by_key(|b| std::cmp::Reverse(b.end_line.saturating_sub(b.start_line)));
        out.push((f, missed));
    }
    out
}

/// `(reached, total)` blocks for a tier.
pub fn tier_totals(results: &Results, tier: Tier) -> (usize, usize) {
    results.tier_block_totals(tier)
}

/// One-line result, e.g. `5 tests · 4 passed · 1 failed · frontend 8/10 blocks · backend 12/19 blocks`.
pub fn one_line(results: &Results) -> String {
    let passed = results
        .tests
        .iter()
        .filter(|t| t.status == TestStatus::Passed)
        .count();
    let failed = results
        .tests
        .iter()
        .filter(|t| t.status.is_failure())
        .count();
    let skipped = results
        .tests
        .iter()
        .filter(|t| t.status == TestStatus::Skipped)
        .count();
    let (fr, ft) = tier_totals(results, Tier::Frontend);
    let (br, bt) = tier_totals(results, Tier::Backend);
    let mut s = format!(
        "{} tests · {passed} passed · {failed} failed",
        results.tests.len()
    );
    if skipped > 0 {
        s.push_str(&format!(" · {skipped} skipped"));
    }
    s.push_str(&format!(
        " · frontend {fr}/{ft} blocks · backend {br}/{bt} blocks"
    ));
    s
}

pub(crate) fn write(path: &std::path::Path, data: impl AsRef<[u8]>) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| ReportError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    std::fs::write(path, data).map_err(|source| ReportError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Path shown in LCOV/Cobertura: the source's folder (when local) joined with the file path.
pub fn display_path(results: &Results, f: &FileRecord, base: Option<&std::path::Path>) -> String {
    let src = results
        .sources
        .iter()
        .find(|s| s.name == f.source)
        .and_then(|s| s.path.as_deref());
    match (src, base) {
        (Some(src), Some(base)) => {
            let full = std::path::Path::new(src).join(&f.path);
            let rel = full
                .strip_prefix(base)
                .map(|p| p.to_path_buf())
                .unwrap_or(full);
            rel.to_string_lossy().replace('\\', "/")
        }
        (Some(src), None) => std::path::Path::new(src)
            .join(&f.path)
            .to_string_lossy()
            .replace('\\', "/"),
        _ => f.path.clone(),
    }
}

#[cfg(test)]
pub(crate) mod fixture;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn union_counts_tests_per_line_and_block() {
        let r = fixture::results();
        let u = union(&r);
        let fe = &u["f_fe"];
        assert_eq!(fe.line_hits.get(&2), Some(&2));
        assert_eq!(fe.line_hits.get(&6), Some(&1));
        assert!(fe.missed.contains(&9));
        assert_eq!(fe.block_hits.get("b_render"), Some(&2));
        assert_eq!(
            one_line(&r),
            "2 tests · 1 passed · 1 failed · frontend 2/3 blocks · backend 1/2 blocks"
        );
    }

    #[test]
    fn gaps_list_unreached_blocks() {
        let r = fixture::results();
        let g = gaps(&r);
        let names: Vec<String> = g
            .iter()
            .flat_map(|(f, bs)| bs.iter().map(move |b| format!("{}:{}", f.path, b.name)))
            .collect();
        assert_eq!(names, ["src/app.js:catch", "src/server.js:refund()"]);
    }

    #[test]
    fn failure_points_to_a_tier() {
        let r = fixture::results();
        assert_eq!(failure_tier(&r, &r.tests[1]), "frontend");
    }
}
