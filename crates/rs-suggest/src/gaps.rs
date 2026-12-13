// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! The run's gaps: blocks no test reached, numbered `g1`, `g2`, … in the
//! order the report's Gaps view lists them.

use std::collections::{HashMap, HashSet};

use rs_model::{BlockKind, Results, Tier};

/// One unreached block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    /// `g1`, `g2`, …
    pub id: String,
    pub file_id: String,
    /// Path relative to its source's root.
    pub path: String,
    pub source: String,
    pub tier: Tier,
    pub backend: Option<String>,
    pub block_id: String,
    pub kind: BlockKind,
    pub name: String,
    pub start_line: u32,
    pub end_line: u32,
}

impl Gap {
    pub fn lines(&self) -> u32 {
        self.end_line.saturating_sub(self.start_line) + 1
    }
}

/// Every block no test reached. Files with the most unreached blocks come
/// first (then the most unreached lines, then path); inside a file, the
/// largest blocks first, then by line.
pub fn gaps(results: &Results) -> Vec<Gap> {
    let mut reached: HashMap<&str, HashSet<&str>> = HashMap::new();
    for t in &results.tests {
        for (fid, c) in &t.coverage {
            reached
                .entry(fid.as_str())
                .or_default()
                .extend(c.blocks.iter().map(String::as_str));
        }
    }
    let mut groups: Vec<(u32, Vec<Gap>)> = Vec::new();
    for f in &results.files {
        let hit = reached.get(f.id.as_str());
        let mut missed: Vec<Gap> = f
            .blocks
            .iter()
            .filter(|b| !hit.is_some_and(|h| h.contains(b.id.as_str())))
            .map(|b| Gap {
                id: String::new(),
                file_id: f.id.clone(),
                path: f.path.clone(),
                source: f.source.clone(),
                tier: f.tier,
                backend: f.backend.clone(),
                block_id: b.id.clone(),
                kind: b.kind,
                name: b.name.clone(),
                start_line: b.start_line,
                end_line: b.end_line,
            })
            .collect();
        if missed.is_empty() {
            continue;
        }
        missed.sort_by(|a, b| {
            b.lines()
                .cmp(&a.lines())
                .then(a.start_line.cmp(&b.start_line))
        });
        let lines = missed.iter().map(Gap::lines).sum();
        groups.push((lines, missed));
    }
    groups.sort_by(|(la, a), (lb, b)| {
        b.len()
            .cmp(&a.len())
            .then(lb.cmp(la))
            .then(a[0].path.cmp(&b[0].path))
    });
    let mut out: Vec<Gap> = groups.into_iter().flat_map(|(_, g)| g).collect();
    for (i, g) in out.iter_mut().enumerate() {
        g.id = format!("g{}", i + 1);
    }
    out
}

/// Distinct backend routes the run saw, most requested first:
/// (`METHOD /path`, request count, statuses seen).
pub fn routes(results: &Results) -> Vec<(String, u32, Vec<u16>)> {
    let mut map: Vec<(String, u32, Vec<u16>)> = Vec::new();
    for t in &results.tests {
        for r in &t.requests {
            let path = r.path.split('?').next().unwrap_or(&r.path);
            let key = format!("{} {path}", r.method);
            match map.iter_mut().find(|(k, _, _)| *k == key) {
                Some((_, n, st)) => {
                    *n += 1;
                    if !st.contains(&r.status) {
                        st.push(r.status);
                    }
                }
                None => map.push((key, 1, vec![r.status])),
            }
        }
    }
    map.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    for (_, _, st) in &mut map {
        st.sort_unstable();
    }
    map
}
