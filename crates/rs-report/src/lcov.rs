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
    // Each branch block is one branch point with two outcomes, "entered" and
    // "not entered", anchored on a counted line: the block's own first line,
    // else its first counted line. lcov 2 checks that a hit line has an
    // evaluated outcome and that branches on a line that did not run are
    // marked "-" (not evaluated), so the two must agree. A block that ran
    // proves its anchor line ran, so that line's count is raised to match.
    let mut lines = line_counts.clone();
    let mut anchored: Vec<(u32, u32)> = Vec::new();
    for b in f.blocks.iter().filter(|b| !b.kind.is_function_like()) {
        let anchor = if lines.contains_key(&b.start_line) {
            Some(b.start_line)
        } else {
            lines
                .range(b.start_line..=b.end_line)
                .next()
                .map(|(l, _)| *l)
        };
        let Some(line) = anchor else { continue };
        let c = block_counts.get(&b.id).copied().unwrap_or(0);
        let da = lines.entry(line).or_insert(0);
        *da = (*da).max(c);
        anchored.push((line, c));
    }
    let mut brf = 0;
    let mut brh = 0;
    let mut per_line: HashMap<u32, u32> = HashMap::new();
    for (line, entered) in anchored {
        let block = per_line.entry(line).or_insert(0);
        let ran = lines.get(&line).copied().unwrap_or(0);
        if ran == 0 {
            let _ = writeln!(out, "BRDA:{line},{block},0,-");
            let _ = writeln!(out, "BRDA:{line},{block},1,-");
        } else {
            let skipped = ran - entered.min(ran);
            let _ = writeln!(out, "BRDA:{line},{block},0,{entered}");
            let _ = writeln!(out, "BRDA:{line},{block},1,{skipped}");
            brh += u32::from(entered > 0) + u32::from(skipped > 0);
        }
        *block += 1;
        brf += 2;
    }
    let _ = writeln!(out, "BRF:{brf}");
    let _ = writeln!(out, "BRH:{brh}");
    let mut lh = 0;
    for (line, c) in &lines {
        let _ = writeln!(out, "DA:{line},{c}");
        if *c > 0 {
            lh += 1;
        }
    }
    let _ = writeln!(out, "LF:{}", lines.len());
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

    /// The consistency rules lcov 2's `genhtml` enforces between lines and
    /// branches: every branch sits on a line with a `DA` record; a line that
    /// ran has an outcome that was taken; a line that did not run has only
    /// "-" (not evaluated) outcomes.
    fn assert_lcov2_consistent(text: &str) {
        for section in text.split("end_of_record") {
            let mut da: HashMap<u32, u64> = HashMap::new();
            let mut brda: HashMap<u32, Vec<String>> = HashMap::new();
            for line in section.lines() {
                if let Some(rest) = line.strip_prefix("DA:") {
                    let (l, c) = rest.split_once(',').unwrap();
                    da.insert(l.parse().unwrap(), c.parse().unwrap());
                } else if let Some(rest) = line.strip_prefix("BRDA:") {
                    let parts: Vec<&str> = rest.split(',').collect();
                    brda.entry(parts[0].parse().unwrap())
                        .or_default()
                        .push(parts[3].to_string());
                }
            }
            for (line, outcomes) in &brda {
                let hits = *da
                    .get(line)
                    .unwrap_or_else(|| panic!("branch on line {line} has no DA record"));
                if hits > 0 {
                    assert!(
                        outcomes.iter().any(|o| o != "-" && o != "0"),
                        "line {line} ran but no branch outcome was taken: {outcomes:?}"
                    );
                } else {
                    assert!(
                        outcomes.iter().all(|o| o == "-"),
                        "line {line} did not run but has evaluated branches: {outcomes:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn lines_and_branches_agree_the_way_lcov_2_checks() {
        assert_lcov2_consistent(&render(&fixture::results(), None));
        // A real run: shop-node, where `if (!coupon)` runs but is never entered.
        let shop: Results = serde_json::from_str(include_str!(
            "../../rs-suggest/src/testdata/shop-node.results.json"
        ))
        .unwrap();
        let text = render(&shop, None);
        assert_lcov2_consistent(&text);
        assert!(text.contains("BRDA:12,0,0,0\nBRDA:12,0,1,1\n"), "{text}");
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
