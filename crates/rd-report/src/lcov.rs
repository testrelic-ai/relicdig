// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! LCOV: one `TN:` section per test, then a merged section over all tests.
//!
//! Test names are reduced to `[A-Za-z0-9_]` (lcov tools reject other
//! characters) and made unique. Functions, methods and callbacks become `FN`
//! records; branch blocks become `BRDA` records.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use rd_model::{FileRecord, Results};

use crate::display_path;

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

/// One file as LCOV sees it: a path is one `SF`, even when two tiers report
/// the file (a Next.js module in the browser and on the server). The first
/// record stands for the path; the others' block IDs map onto its blocks.
struct PathFile<'a> {
    first: &'a FileRecord,
    /// Every record of the path, in `results.files` order.
    records: Vec<&'a FileRecord>,
    /// Block ID in any record of the path -> block ID in `first`.
    blocks: HashMap<&'a str, &'a str>,
}

/// The records grouped by path, in one pass over `results.files`, and file
/// ID -> index into the returned paths.
fn paths(results: &Results) -> (Vec<PathFile<'_>>, HashMap<&str, usize>) {
    let mut out: Vec<PathFile<'_>> = Vec::new();
    let mut by_path: HashMap<(&str, &str), usize> = HashMap::new();
    let mut by_id = HashMap::new();
    for f in &results.files {
        let i = *by_path
            .entry((f.source.as_str(), f.path.as_str()))
            .or_insert_with(|| {
                out.push(PathFile {
                    first: f,
                    records: Vec::new(),
                    blocks: HashMap::new(),
                });
                out.len() - 1
            });
        let p = &mut out[i];
        p.records.push(f);
        // The same text scans to the same blocks in the same order; else
        // pair them by kind, name and line.
        let same = f.sha256 == p.first.sha256 && f.blocks.len() == p.first.blocks.len();
        for (k, b) in f.blocks.iter().enumerate() {
            let to = if same {
                Some(&p.first.blocks[k])
            } else {
                p.first
                    .blocks
                    .iter()
                    .find(|o| o.kind == b.kind && o.name == b.name && o.start_line == b.start_line)
            };
            if let Some(to) = to {
                p.blocks.insert(b.id.as_str(), to.id.as_str());
            }
        }
        by_id.insert(f.id.as_str(), i);
    }
    (out, by_id)
}

/// One test's coverage of one path: every record's, merged (a line or block
/// counts when any tier ran it). Block IDs are the first record's.
#[derive(Default)]
struct Merged {
    blocks: HashSet<String>,
    hit: BTreeSet<u32>,
    miss: BTreeSet<u32>,
}

/// Render the LCOV file. Paths are relative to `base` when given.
pub fn render(results: &Results, base: Option<&Path>) -> String {
    let mut out = String::new();
    let (paths, by_id) = paths(results);
    // Per path: line -> tests that hit it, block -> tests that hit it.
    let mut all_lines: Vec<BTreeMap<u32, u32>> = vec![BTreeMap::new(); paths.len()];
    let mut all_blocks: Vec<HashMap<String, u32>> = vec![HashMap::new(); paths.len()];
    let mut used = HashSet::new();
    for t in &results.tests {
        let mut name = test_name(&t.title);
        if !used.insert(name.clone()) {
            name = format!("{name}_{}", t.id);
            used.insert(name.clone());
        }
        // Paths in the order their first file ID comes in the coverage.
        let mut order: Vec<usize> = Vec::new();
        let mut merged: HashMap<usize, Merged> = HashMap::new();
        for (fid, c) in &t.coverage {
            let Some(&pi) = by_id.get(fid.as_str()) else {
                continue;
            };
            if !merged.contains_key(&pi) {
                order.push(pi);
            }
            let m = merged.entry(pi).or_default();
            for b in &c.blocks {
                if let Some(to) = paths[pi].blocks.get(b.as_str()) {
                    m.blocks.insert((*to).to_string());
                }
            }
            m.hit.extend(c.lines_hit.iter().copied());
            m.miss.extend(c.lines_miss.iter().copied());
        }
        for pi in order {
            let m = &merged[&pi];
            let f = paths[pi].first;
            let _ = writeln!(out, "TN:{name}");
            let mut lines = BTreeMap::new();
            for l in m.miss.difference(&m.hit) {
                lines.insert(*l, 0);
            }
            for l in &m.hit {
                lines.insert(*l, 1);
                *all_lines[pi].entry(*l).or_default() += 1;
            }
            let blocks: HashMap<String, u32> = m.blocks.iter().map(|b| (b.clone(), 1)).collect();
            for b in &m.blocks {
                *all_blocks[pi].entry(b.clone()).or_default() += 1;
            }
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
    for (pi, p) in paths.iter().enumerate() {
        let mut lines: BTreeMap<u32, u32> = BTreeMap::new();
        for f in &p.records {
            for l in &f.code_lines {
                lines.insert(*l, 0);
            }
        }
        for (l, c) in &all_lines[pi] {
            lines.insert(*l, *c);
        }
        out.push_str("TN:\n");
        record(
            &mut out,
            &display_path(results, p.first, base),
            p.first,
            &lines,
            &all_blocks[pi],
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
            "../../rd-suggest/src/testdata/shop-node.results.json"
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

    /// A file in two tiers is one `SF`: a line, block or branch ran when any
    /// tier ran it, and a test that ran it in both counts once.
    #[test]
    fn one_record_per_path_when_two_tiers_report_a_file() {
        let text = render(&fixture::overlap(), None);
        assert_lcov2_consistent(&text);
        let sections: Vec<&str> = text.split("end_of_record\n").collect();
        let shared: Vec<&&str> = sections
            .iter()
            .filter(|s| s.contains("SF:/repo/app/shared.ts"))
            .collect();
        // One per test, and one merged.
        assert_eq!(shared.len(), 3, "{text}");
        assert!(shared[0].starts_with("TN:formats_in_the_browser\n"));
        assert!(shared[0].contains("BRDA:3,0,0,0\n") && shared[0].contains("DA:4,0\n"));
        // The server ran the `if`; the browser ran fmt() too: still one test.
        assert!(shared[1].contains("FNDA:1,fmt()\n") && shared[1].contains("DA:4,1\n"));
        assert!(shared[1].contains("BRDA:3,0,0,1\n"));
        let merged = shared[2];
        assert!(merged.starts_with("TN:\n"));
        assert!(merged.contains("FNDA:2,fmt()\n"), "{merged}");
        assert!(merged.contains("DA:1,2\n") && merged.contains("DA:4,1\n"));
        assert!(merged.contains("LF:5\nLH:5\n"), "{merged}");
        assert_eq!(text.matches("SF:/repo/app/route.ts").count(), 2);
    }
}
