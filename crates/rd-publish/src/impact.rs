// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Which tests a change needs: the changed lines, mapped to blocks with the
//! scanner on the head version, against a run's recorded coverage.
//!
//! Block IDs leave line numbers out, so a baseline from another commit still
//! names the same functions and branches. A change RelicDig cannot tie to
//! blocks (a new file, a config file, a migration) selects every test and
//! says why, so impact analysis is safe by default.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rd_model::{FileRecord, Results, block_id_scoped};
use rd_scan::ScannedFile;
use serde::Serialize;

use crate::diff::Change;

/// What a changed file is to RelicDig.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Under a frontend or backend root: scanned code.
    Code,
    /// Under the e2e root.
    Tests,
    /// Anything else in a source's folder.
    Other,
}

/// One changed file, placed in a source.
#[derive(Debug, Clone)]
pub struct ChangedFile {
    /// Source name and path relative to the source's folder.
    pub source: String,
    pub path: String,
    /// The path to show and link: relative to the repository root.
    pub display: String,
    pub change: Change,
    pub binary: bool,
    pub role: Role,
    /// New-side lines added or changed (1-based).
    pub lines: BTreeSet<u32>,
    /// The file at the head, scanned (code files that still exist).
    pub head: Option<ScannedFile>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SelectedTest {
    pub id: String,
    pub title: String,
    pub file: String,
    pub line: u32,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChangedBlock {
    pub id: String,
    pub source: String,
    /// Path relative to the source's folder.
    pub file: String,
    /// Path relative to the repository root.
    pub path: String,
    /// Start line at the head.
    pub line: u32,
    pub name: String,
    /// Tests whose recorded coverage includes the block.
    pub tests: Vec<String>,
    /// The block did not exist when the run was recorded.
    pub new: bool,
}

/// The answer, also written as `impact.json` for the report's Impact view.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Impact {
    pub base: String,
    pub head: String,
    /// Every test is selected; `all_reasons` says why.
    pub all: bool,
    pub all_reasons: Vec<String>,
    /// IDs of the selected tests, in the run's order (the report reads this).
    pub tests: Vec<String>,
    pub selected: Vec<SelectedTest>,
    pub changed: Vec<ChangedBlock>,
    /// Changed blocks no test in the run reached.
    pub uncovered: Vec<ChangedBlock>,
    /// Changed code lines under the roots, and how many of them a test ran in
    /// this run (meaningful when the run was made on the head).
    pub lines_changed: usize,
    pub lines_covered: usize,
    /// Changed files that cannot affect a test (documentation, images).
    pub ignored: Vec<String>,
}

/// Files that are never code or configuration.
pub fn ignorable(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    matches!(
        ext,
        "md" | "markdown"
            | "rst"
            | "adoc"
            | "txt"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "ico"
            | "svg"
            | "pdf"
    ) || matches!(
        name,
        "license" | "license-mit" | "licence" | "authors" | "changelog" | "codeowners"
    )
}

struct FileUnion {
    /// block ID -> tests that hit it
    blocks: HashMap<String, Vec<usize>>,
    /// tests with any coverage in the file
    tests: Vec<usize>,
    lines_hit: BTreeSet<u32>,
}

fn unions(results: &Results) -> HashMap<&str, FileUnion> {
    let mut out: HashMap<&str, FileUnion> = HashMap::new();
    for (ti, t) in results.tests.iter().enumerate() {
        for (fid, c) in &t.coverage {
            let u = out.entry(fid.as_str()).or_insert_with(|| FileUnion {
                blocks: HashMap::new(),
                tests: Vec::new(),
                lines_hit: BTreeSet::new(),
            });
            u.tests.push(ti);
            u.lines_hit.extend(c.lines_hit.iter().copied());
            for b in &c.blocks {
                u.blocks.entry(b.clone()).or_default().push(ti);
            }
        }
    }
    out
}

/// Map `files` onto `results`.
pub fn compute(results: &Results, files: &[ChangedFile], base: &str, head: &str) -> Impact {
    let u = unions(results);
    let mut picked: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    let mut pick = |ti: usize, why: String| {
        picked.entry(ti).or_default().insert(why);
    };
    let mut out = Impact {
        base: base.to_string(),
        head: head.to_string(),
        ..Impact::default()
    };
    let mut changed: BTreeMap<(String, String), ChangedBlock> = BTreeMap::new();

    for f in files {
        if ignorable(&f.display) {
            out.ignored.push(f.display.clone());
            continue;
        }
        match f.role {
            Role::Other => {
                out.all_reasons.push(format!(
                    "{} changed, and RelicDig cannot tell which tests it affects (configuration, migrations, assets)",
                    f.display
                ));
            }
            Role::Tests => {
                let owners: Vec<usize> = results
                    .tests
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| {
                        f.display == t.file || f.display.ends_with(&format!("/{}", t.file))
                    })
                    .map(|(i, _)| i)
                    .collect();
                if owners.is_empty() {
                    out.all_reasons.push(format!(
                        "{} in the test folder changed (a helper, fixture or config every test may use)",
                        f.display
                    ));
                } else {
                    for ti in owners {
                        pick(ti, format!("its test file {} changed", f.display));
                    }
                }
            }
            Role::Code => {
                // A file can have a record per tier (a Next.js module in the
                // browser and on the server); a test that ran it in any counts.
                let records: Vec<(&FileRecord, Option<&FileUnion>)> = results
                    .files
                    .iter()
                    .filter(|r| r.source == f.source && r.path == f.path)
                    .map(|r| (r, u.get(r.id.as_str())))
                    .collect();
                let file_tests = || {
                    let mut ts: BTreeSet<usize> = BTreeSet::new();
                    for (_, fu) in &records {
                        if let Some(fu) = fu {
                            ts.extend(fu.tests.iter().copied());
                        }
                    }
                    ts
                };
                if f.change == Change::Deleted {
                    for ti in file_tests() {
                        pick(
                            ti,
                            format!("it ran code in {}, which was deleted", f.display),
                        );
                    }
                    continue;
                }
                let Some(scan) = f.head.as_ref().filter(|_| !f.binary) else {
                    out.all_reasons
                        .push(format!("{} changed and could not be read", f.display));
                    continue;
                };
                if records.is_empty() {
                    out.all_reasons.push(format!(
                        "{} is new to RelicDig: no recorded test has run it yet",
                        f.display
                    ));
                }
                let mut module_level = false;
                for &line in &f.lines {
                    let Some(info) = scan.lines.get(line.saturating_sub(1) as usize) else {
                        continue;
                    };
                    if info.first_code.is_none() {
                        continue;
                    }
                    match info.owner {
                        Some(bi) => {
                            out.lines_changed += 1;
                            if records
                                .iter()
                                .any(|(_, fu)| fu.is_some_and(|fu| fu.lines_hit.contains(&line)))
                            {
                                out.lines_covered += 1;
                            }
                            let b = &scan.blocks[bi];
                            // The head block's ID in each record's scope.
                            let mut tests: BTreeSet<usize> = BTreeSet::new();
                            let mut known = false;
                            for (r, fu) in &records {
                                let id = block_id_scoped(
                                    &f.source,
                                    &f.path,
                                    b.kind,
                                    &b.qualified_name,
                                    b.ordinal,
                                    r.scope.as_deref(),
                                );
                                known |= r.blocks.iter().any(|rb| rb.id == id);
                                if let Some(ts) = fu.and_then(|fu| fu.blocks.get(&id)) {
                                    tests.extend(ts.iter().copied());
                                }
                            }
                            changed
                                .entry((f.display.clone(), b.id.clone()))
                                .or_insert_with(|| ChangedBlock {
                                    id: b.id.clone(),
                                    source: f.source.clone(),
                                    file: f.path.clone(),
                                    path: f.display.clone(),
                                    line: b.start_line,
                                    name: b.name.clone(),
                                    tests: tests
                                        .iter()
                                        .map(|&ti| results.tests[ti].id.clone())
                                        .collect(),
                                    new: !known,
                                });
                        }
                        None => module_level = true,
                    }
                }
                if module_level {
                    for ti in file_tests() {
                        pick(
                            ti,
                            format!("module-level code changed in {}, which it ran", f.display),
                        );
                    }
                }
            }
        }
    }

    let index: HashMap<&str, usize> = results
        .tests
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id.as_str(), i))
        .collect();
    for b in changed.values() {
        for id in &b.tests {
            if let Some(&ti) = index.get(id.as_str()) {
                pick(ti, format!("it ran {} in {}", b.name, b.path));
            }
        }
    }
    out.changed = changed.into_values().collect();
    out.uncovered = out
        .changed
        .iter()
        .filter(|b| b.tests.is_empty())
        .cloned()
        .collect();
    out.all = !out.all_reasons.is_empty();
    if out.all {
        for ti in 0..results.tests.len() {
            pick(ti, "every test is selected (see all_reasons)".into());
        }
    }
    out.selected = picked
        .into_iter()
        .map(|(ti, why)| {
            let t = &results.tests[ti];
            SelectedTest {
                id: t.id.clone(),
                title: t.title.clone(),
                file: t.file.clone(),
                line: t.line,
                reasons: why.into_iter().collect(),
            }
        })
        .collect();
    out.tests = out.selected.iter().map(|t| t.id.clone()).collect();
    out
}

/// Escape a string for a JavaScript regular expression.
fn re_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        if "\\^$.|?*+()[]{}/".contains(c) {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

/// A Playwright `--grep` pattern selecting exactly these tests. Playwright
/// matches it against the project, file and titles joined by spaces.
pub fn grep_pattern(impact: &Impact) -> String {
    if impact.all {
        return ".".into();
    }
    if impact.selected.is_empty() {
        // Matches no title.
        return "$^".into();
    }
    let alts: Vec<String> = impact
        .selected
        .iter()
        .map(|t| {
            let title: Vec<String> = t.title.split(" › ").map(re_escape).collect();
            format!("{} {}$", re_escape(&t.file), title.join(" "))
        })
        .collect();
    format!("(?:{})", alts.join("|"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_model::{FileCoverage, TestResult, TestStatus, Tier};
    use rd_scan::{Lang, scan_source};

    const CODE: &str = "import x from 'y';\nexport function pay(n) {\n  if (!n) {\n    return 0;\n  }\n  return n * 2;\n}\nexport function refund() {\n  return 1;\n}\n";

    fn test(
        id: &str,
        title: &str,
        file: &str,
        fid: &str,
        blocks: &[&str],
        lines: &[u32],
    ) -> TestResult {
        let mut coverage = BTreeMap::new();
        coverage.insert(
            fid.to_string(),
            FileCoverage {
                blocks: blocks.iter().map(|b| b.to_string()).collect(),
                lines_hit: lines.to_vec(),
                lines_miss: vec![],
            },
        );
        TestResult {
            id: id.into(),
            title: title.into(),
            file: file.into(),
            line: 1,
            project: "chromium".into(),
            status: TestStatus::Passed,
            duration_ms: 0,
            settled_ms: 0,
            settle_capped: false,
            error: None,
            trace_id: String::new(),
            worker: 0,
            repeat: None,
            repeats: None,
            repeat_statuses: vec![],
            nondeterministic: vec![],
            requests: vec![],
            coverage,
        }
    }

    fn setup() -> (Results, ScannedFile) {
        let scan = scan_source("web", "src/pay.js", Lang::JavaScript, CODE).unwrap();
        let pay = scan
            .blocks
            .iter()
            .find(|b| b.name == "pay()")
            .unwrap()
            .id
            .clone();
        let branch = scan
            .blocks
            .iter()
            .find(|b| b.name.starts_with("if"))
            .unwrap()
            .id
            .clone();
        let fid = scan.id.clone();
        let results = Results {
            schema_version: 1,
            tool: Default::default(),
            run: serde_json::from_value(serde_json::json!({ "id": "r", "project": "p", "started_at": "x", "wall_ms": 0, "workers": 1, "mode": "spawn", "config_sha256": "" })).unwrap(),
            sources: vec![],
            files: vec![scan.to_record(Tier::Frontend, None)],
            tests: vec![
                test("t_a", "pay › with a number", "pay.spec.js", &fid, &[&pay], &[2, 3, 6]),
                test("t_b", "pay › with nothing", "pay.spec.js", &fid, &[&pay, &branch], &[2, 3, 4]),
                test("t_c", "other › thing", "other.spec.js", "f_other", &[], &[]),
            ],
            warnings: vec![],
        };
        (results, scan)
    }

    fn changed(scan: &ScannedFile, lines: &[u32]) -> ChangedFile {
        ChangedFile {
            source: "web".into(),
            path: "src/pay.js".into(),
            display: "web/src/pay.js".into(),
            change: Change::Modified,
            binary: false,
            role: Role::Code,
            lines: lines.iter().copied().collect(),
            head: Some(scan.clone()),
        }
    }

    #[test]
    fn a_changed_branch_selects_the_tests_that_ran_it() {
        let (results, scan) = setup();
        let im = compute(&results, &[changed(&scan, &[4])], "main", "HEAD");
        assert!(!im.all);
        assert_eq!(im.tests, vec!["t_b"]);
        assert_eq!(im.changed.len(), 1);
        assert!(im.uncovered.is_empty());
        assert_eq!((im.lines_changed, im.lines_covered), (1, 1));
        assert_eq!(grep_pattern(&im), "(?:pay\\.spec\\.js pay with nothing$)");
    }

    #[test]
    fn a_changed_function_header_selects_everyone_who_ran_it() {
        let (results, scan) = setup();
        let im = compute(&results, &[changed(&scan, &[6])], "main", "HEAD");
        assert_eq!(im.tests, vec!["t_a", "t_b"]);
    }

    #[test]
    fn code_no_test_ran_is_uncovered() {
        let (results, scan) = setup();
        let im = compute(&results, &[changed(&scan, &[9])], "main", "HEAD");
        assert!(im.tests.is_empty());
        assert_eq!(im.uncovered.len(), 1);
        assert_eq!(im.uncovered[0].name, "refund()");
        assert_eq!(grep_pattern(&im), "$^");
    }

    #[test]
    fn module_level_changes_select_every_test_of_the_file() {
        let (results, scan) = setup();
        let im = compute(&results, &[changed(&scan, &[1])], "main", "HEAD");
        assert_eq!(im.tests, vec!["t_a", "t_b"]);
    }

    #[test]
    fn unknown_files_select_everything_and_docs_nothing() {
        let (results, scan) = setup();
        let mut new = changed(&scan, &[1]);
        new.path = "src/new.js".into();
        new.display = "web/src/new.js".into();
        let im = compute(&results, &[new], "main", "HEAD");
        assert!(im.all);
        assert_eq!(im.tests.len(), 3);
        assert!(im.all_reasons[0].contains("new to RelicDig"));
        assert_eq!(grep_pattern(&im), ".");

        let mut cfg = changed(&scan, &[1]);
        cfg.role = Role::Other;
        cfg.display = "web/package.json".into();
        assert!(compute(&results, &[cfg], "main", "HEAD").all);

        let mut doc = changed(&scan, &[1]);
        doc.role = Role::Other;
        doc.display = "web/README.md".into();
        let im = compute(&results, &[doc], "main", "HEAD");
        assert!(!im.all);
        assert_eq!(im.ignored, vec!["web/README.md"]);
    }

    #[test]
    fn a_changed_spec_selects_its_tests() {
        let (results, scan) = setup();
        let mut spec = changed(&scan, &[1]);
        spec.role = Role::Tests;
        spec.display = "tests/other.spec.js".into();
        let im = compute(&results, &[spec], "main", "HEAD");
        assert_eq!(im.tests, vec!["t_c"]);
    }

    /// pay.js in the frontend and, with scoped IDs, in backend `next`: a test
    /// that ran the changed code in either tier is selected.
    #[test]
    fn a_file_in_two_tiers_selects_the_tests_of_both() {
        let (mut results, scan) = setup();
        let mut server = scan.clone();
        server.rescope("backend:next");
        let branch = server
            .blocks
            .iter()
            .find(|b| b.name.starts_with("if"))
            .unwrap()
            .id
            .clone();
        let pay = server.blocks[0].id.clone();
        results
            .files
            .push(server.to_record(Tier::Backend, Some("next".into())));
        // t_c ran the branch on the server only; t_a ran pay() in the browser.
        results.tests[2] = test(
            "t_c",
            "other › thing",
            "other.spec.js",
            &server.id,
            &[&pay, &branch],
            &[2, 3, 4],
        );
        let im = compute(&results, &[changed(&scan, &[4])], "main", "HEAD");
        assert!(!im.all, "{:?}", im.all_reasons);
        assert_eq!(im.tests, vec!["t_b", "t_c"]);
        assert_eq!(im.changed.len(), 1, "one changed block, whatever the tiers");
        assert_eq!(im.changed[0].id, scan.blocks[1].id, "the plain ID");
        assert!(!im.changed[0].new);
        assert_eq!((im.lines_changed, im.lines_covered), (1, 1));
        // A block only the server copy knows is not new either.
        let im = compute(&results, &[changed(&scan, &[6])], "main", "HEAD");
        assert_eq!(im.tests, vec!["t_a", "t_b", "t_c"]);
    }
}
