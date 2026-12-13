// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! LCOV: one `TN:` section per test, then a merged section over all tests.
//!
//! Test names are reduced to `[A-Za-z0-9_]` (lcov tools reject other
//! characters) and made unique. Functions, methods and callbacks become `FN`
//! records; branch blocks become `BRDA` records.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use rs_model::{FileRecord, Results};

use crate::{display_path, union};

/// `[A-Za-z0-9_]` only, no repeated or edge underscores.
pub fn test_name(title: &str) -> String {
    let mut s = String::with_capacity(title.len());
    let mut last_us = true;
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c);
            last_us = false;
        } else if !last_us {
            s.push('_');
            last_us = true;
        }
    }
    while s.ends_with('_') {
        s.pop();
    }
    if s.is_empty() { "test".into() } else { s }
}

/// Unique LCOV function names within one file.
fn function_names(f: &FileRecord) -> HashMap<&str, String> {
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut out = HashMap::new();
    for b in f.blocks.iter().filter(|b| b.kind.is_function_like()) {
        let base = b.name.replace(['\n', '\r'], " ");
        let n = seen.entry(base.clone()).or_insert(0);
        let name = if *n == 0 {
            base.clone()
        } else {
            format!("{base} #{}", *n + 1)
        };
        *n += 1;
        out.insert(b.id.as_str(), name);
    }
    out
}

/// One `SF` record.
fn record(
    out: &mut String,
    path: &str,
    f: &FileRecord,
    line_counts: &BTreeMap<u32, u32>,
    block_counts: &HashMap<String, u32>,
) {
    let names = function_names(f);
    let _ = writeln!(out, "SF:{path}");
    let mut fnh = 0;
    let mut fnf = 0;
    for b in f.blocks.iter().filter(|b| b.kind.is_function_like()) {
        let _ = writeln!(out, "FN:{},{}", b.start_line, names[b.id.as_str()]);
    }
    for b in f.blocks.iter().filter(|b| b.kind.is_function_like()) {
        let c = block_counts.get(&b.id).copied().unwrap_or(0);
        fnf += 1;
        if c > 0 {
            fnh += 1;
        }
        let _ = writeln!(out, "FNDA:{c},{}", names[b.id.as_str()]);
    }
    let _ = writeln!(out, "FNF:{fnf}");
    let _ = writeln!(out, "FNH:{fnh}");
    let mut brf = 0;
    let mut brh = 0;
    let mut per_line: HashMap<u32, u32> = HashMap::new();
    for b in f.blocks.iter().filter(|b| !b.kind.is_function_like()) {
        let idx = per_line.entry(b.start_line).or_insert(0);
        let c = block_counts.get(&b.id).copied().unwrap_or(0);
        let _ = writeln!(out, "BRDA:{},0,{},{c}", b.start_line, *idx);
        *idx += 1;
        brf += 1;
        if c > 0 {
            brh += 1;
        }
    }
    let _ = writeln!(out, "BRF:{brf}");
    let _ = writeln!(out, "BRH:{brh}");
    let mut lh = 0;
    for (line, c) in line_counts {
        let _ = writeln!(out, "DA:{line},{c}");
        if *c > 0 {
            lh += 1;
        }
    }
    let _ = writeln!(out, "LF:{}", line_counts.len());
    let _ = writeln!(out, "LH:{lh}");
    out.push_str("end_of_record\n");
}

/// Render the LCOV file. Paths are relative to `base` when given.
pub fn render(results: &Results, base: Option<&Path>) -> String {
    let mut out = String::new();
    let files: HashMap<&str, &FileRecord> =
        results.files.iter().map(|f| (f.id.as_str(), f)).collect();
    let mut used = HashSet::new();
    for t in &results.tests {
        let mut name = test_name(&t.title);
        if !used.insert(name.clone()) {
            name = format!("{name}_{}", t.id);
            used.insert(name.clone());
        }
        for (fid, c) in &t.coverage {
            let Some(f) = files.get(fid.as_str()) else {
                continue;
            };
            let _ = writeln!(out, "TN:{name}");
            let mut lines = BTreeMap::new();
            for l in &c.lines_miss {
                lines.insert(*l, 0);
            }
            for l in &c.lines_hit {
                lines.insert(*l, 1);
            }
            let blocks: HashMap<String, u32> = c.blocks.iter().map(|b| (b.clone(), 1)).collect();
            record(
                &mut out,
                &display_path(results, f, base),
                f,
                &lines,
                &blocks,
            );
        }
    }
    // Merged over all tests: counts are numbers of tests.
    let u = union(results);
    for f in &results.files {
        let fu = u.get(&f.id).cloned().unwrap_or_default();
        let mut lines: BTreeMap<u32, u32> = fu.missed.iter().map(|l| (*l, 0)).collect();
        for (l, c) in &fu.line_hits {
            lines.insert(*l, *c);
        }
        out.push_str("TN:\n");
        record(
            &mut out,
            &display_path(results, f, base),
            f,
            &lines,
            &fu.block_hits,
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    #[test]
    fn names_are_lcov_safe() {
        assert_eq!(
            test_name("checkout › guest pays with card"),
            "checkout_guest_pays_with_card"
        );
        assert_eq!(test_name("  ›› "), "test");
    }

    #[test]
    fn per_test_and_merged_sections() {
        let text = render(&fixture::results(), Some(Path::new("/repo")));
        insta::assert_snapshot!(text);
    }

    #[test]
    fn every_record_is_well_formed() {
        let text = render(&fixture::results(), None);
        let mut in_record = false;
        for line in text.lines() {
            let tag = line.split(':').next().unwrap();
            match tag {
                "TN" => assert!(!in_record),
                "SF" => in_record = true,
                "end_of_record" => in_record = false,
                "FN" | "FNDA" | "FNF" | "FNH" | "BRDA" | "BRF" | "BRH" | "DA" | "LF" | "LH" => {
                    assert!(in_record, "{line}")
                }
                other => panic!("unexpected record {other}"),
            }
        }
        assert!(!in_record);
    }
}
