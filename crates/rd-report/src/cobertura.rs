// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Cobertura XML (coverage-04 DTD): merged line coverage, with block hits as
//! branch-like entries, for GitLab, Azure DevOps and Jenkins coverage widgets.
//! Hits count the tests that executed a line.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::Path;

use quick_xml::escape::escape;
use rd_model::{FileRecord, Results, Tier};

use crate::{FileUnion, display_path, union};

fn rate(covered: usize, valid: usize) -> String {
    if valid == 0 {
        "1".into()
    } else {
        format!("{:.4}", covered as f64 / valid as f64)
    }
}

struct Lines {
    /// line -> (hits, branch blocks starting there, branch blocks hit)
    by_line: BTreeMap<u32, (u32, usize, usize)>,
}

fn lines_for(f: &FileRecord, u: &FileUnion) -> Lines {
    let mut by_line: BTreeMap<u32, (u32, usize, usize)> = BTreeMap::new();
    for l in &u.missed {
        by_line.insert(*l, (0, 0, 0));
    }
    for (l, c) in &u.line_hits {
        by_line.insert(*l, (*c, 0, 0));
    }
    for b in f.blocks.iter().filter(|b| !b.kind.is_function_like()) {
        let e = by_line.entry(b.start_line).or_insert((0, 0, 0));
        e.1 += 1;
        if u.block_hits.contains_key(&b.id) {
            e.2 += 1;
        }
    }
    Lines { by_line }
}

fn line_xml(out: &mut String, indent: &str, line: u32, hits: u32, branches: usize, hit: usize) {
    if let Some(pct) = (hit * 100).checked_div(branches) {
        let _ = writeln!(
            out,
            "{indent}<line number=\"{line}\" hits=\"{hits}\" branch=\"true\" condition-coverage=\"{pct}% ({hit}/{branches})\"/>"
        );
    } else {
        let _ = writeln!(
            out,
            "{indent}<line number=\"{line}\" hits=\"{hits}\" branch=\"false\"/>"
        );
    }
}

/// Render `cobertura.xml`. Paths are relative to `base` when given.
pub fn render(results: &Results, base: Option<&Path>, timestamp: u64) -> String {
    let u = union(results);
    let empty = FileUnion::default();
    // package name -> files
    let mut packages: BTreeMap<String, Vec<&FileRecord>> = BTreeMap::new();
    for f in &results.files {
        let pkg = match (f.tier, &f.backend) {
            (Tier::Frontend, _) => format!("frontend.{}", f.source),
            (Tier::Backend, Some(b)) => format!("backend.{b}"),
            (Tier::Backend, None) => format!("backend.{}", f.source),
        };
        packages.entry(pkg).or_default().push(f);
    }

    // The run's totals count a line once, even when two tiers report its
    // file: (path, line) -> (hits in any tier, branch blocks, branch blocks hit).
    let mut totals: BTreeMap<(String, u32), (bool, usize, usize)> = BTreeMap::new();
    let mut body = String::new();
    for (pkg, files) in &packages {
        let mut p_tot = (0usize, 0usize, 0usize, 0usize);
        let mut classes = String::new();
        for f in files {
            let fu = u.get(&f.id).unwrap_or(&empty);
            let lines = lines_for(f, fu);
            let lc = lines.by_line.values().filter(|(h, _, _)| *h > 0).count();
            let lv = lines.by_line.len();
            let bc: usize = lines.by_line.values().map(|(_, _, h)| *h).sum();
            let bv: usize = lines.by_line.values().map(|(_, n, _)| *n).sum();
            p_tot = (p_tot.0 + lc, p_tot.1 + lv, p_tot.2 + bc, p_tot.3 + bv);
            let path = display_path(results, f, base);
            for (l, (h, n, bh)) in &lines.by_line {
                let t = totals.entry((path.clone(), *l)).or_insert((false, 0, 0));
                *t = (t.0 || *h > 0, t.1.max(*n), t.2.max(*bh));
            }
            let class_name = f
                .path
                .rsplit_once('.')
                .map(|(a, _)| a)
                .unwrap_or(&f.path)
                .replace('/', ".");
            let _ = writeln!(
                classes,
                "        <class name=\"{}\" filename=\"{}\" line-rate=\"{}\" branch-rate=\"{}\" complexity=\"0\">",
                escape(&class_name),
                escape(&path),
                rate(lc, lv),
                rate(bc, bv)
            );
            classes.push_str("          <methods>\n");
            let names: HashMap<&str, &str> = f
                .blocks
                .iter()
                .map(|b| (b.id.as_str(), b.name.as_str()))
                .collect();
            for b in f.blocks.iter().filter(|b| b.kind.is_function_like()) {
                let inner: Vec<(&u32, &(u32, usize, usize))> = lines
                    .by_line
                    .iter()
                    .filter(|(l, _)| **l >= b.start_line && **l <= b.end_line)
                    .collect();
                let mc = inner.iter().filter(|(_, (h, _, _))| *h > 0).count();
                let mbc: usize = inner.iter().map(|(_, (_, _, h))| *h).sum();
                let mbv: usize = inner.iter().map(|(_, (_, n, _))| *n).sum();
                let _ = writeln!(
                    classes,
                    "            <method name=\"{}\" signature=\"\" line-rate=\"{}\" branch-rate=\"{}\">",
                    escape(names[b.id.as_str()]),
                    rate(mc, inner.len()),
                    rate(mbc, mbv)
                );
                classes.push_str("              <lines>\n");
                for (l, (h, n, bh)) in inner {
                    line_xml(&mut classes, "                ", *l, *h, *n, *bh);
                }
                classes.push_str("              </lines>\n");
                classes.push_str("            </method>\n");
            }
            classes.push_str("          </methods>\n");
            classes.push_str("          <lines>\n");
            for (l, (h, n, bh)) in &lines.by_line {
                line_xml(&mut classes, "            ", *l, *h, *n, *bh);
            }
            classes.push_str("          </lines>\n");
            classes.push_str("        </class>\n");
        }
        let _ = writeln!(
            body,
            "    <package name=\"{}\" line-rate=\"{}\" branch-rate=\"{}\" complexity=\"0\">",
            escape(pkg.as_str()),
            rate(p_tot.0, p_tot.1),
            rate(p_tot.2, p_tot.3)
        );
        body.push_str("      <classes>\n");
        body.push_str(&classes);
        body.push_str("      </classes>\n");
        body.push_str("    </package>\n");
    }

    let totals = (
        totals.values().filter(|(h, _, _)| *h).count(),
        totals.len(),
        totals.values().map(|(_, _, bh)| bh).sum::<usize>(),
        totals.values().map(|(_, n, _)| n).sum::<usize>(),
    );
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" ?>\n");
    out.push_str(
        "<!DOCTYPE coverage SYSTEM \"http://cobertura.sourceforge.net/xml/coverage-04.dtd\">\n",
    );
    let _ = writeln!(
        out,
        "<coverage line-rate=\"{}\" branch-rate=\"{}\" lines-covered=\"{}\" lines-valid=\"{}\" branches-covered=\"{}\" branches-valid=\"{}\" complexity=\"0\" version=\"{} {}\" timestamp=\"{timestamp}\">",
        rate(totals.0, totals.1),
        rate(totals.2, totals.3),
        totals.0,
        totals.1,
        totals.2,
        totals.3,
        escape(&results.tool.name),
        escape(&results.tool.version),
    );
    out.push_str("  <sources>\n");
    match base {
        Some(b) => {
            let _ = writeln!(
                out,
                "    <source>{}</source>",
                escape(b.to_string_lossy().replace('\\', "/"))
            );
        }
        None => out.push_str("    <source>.</source>\n"),
    }
    out.push_str("  </sources>\n");
    out.push_str("  <packages>\n");
    out.push_str(&body);
    out.push_str("  </packages>\n");
    out.push_str("</coverage>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use quick_xml::Reader;
    use quick_xml::events::Event;

    #[test]
    fn snapshot() {
        insta::assert_snapshot!(render(
            &fixture::results(),
            Some(Path::new("/repo")),
            1_765_643_532
        ));
    }

    /// Checks element nesting, required attributes and undeclared attributes
    /// against coverage-04.dtd (CI also runs `xmllint --dtdvalid` on real output).
    #[test]
    fn follows_the_coverage_04_dtd() {
        let xml = render(&fixture::results(), None, 0);
        // element -> (allowed children, required attributes, optional attributes)
        type Rule = (
            &'static [&'static str],
            &'static [&'static str],
            &'static [&'static str],
        );
        let allowed: HashMap<&str, Rule> = HashMap::from([
            (
                "coverage",
                (
                    &["sources", "packages"][..],
                    &[
                        "line-rate",
                        "branch-rate",
                        "lines-covered",
                        "lines-valid",
                        "branches-covered",
                        "branches-valid",
                        "complexity",
                        "version",
                        "timestamp",
                    ][..],
                    &[][..],
                ),
            ),
            ("sources", (&["source"][..], &[][..], &[][..])),
            ("source", (&[][..], &[][..], &[][..])),
            ("packages", (&["package"][..], &[][..], &[][..])),
            (
                "package",
                (
                    &["classes"][..],
                    &["name", "line-rate", "branch-rate", "complexity"][..],
                    &[][..],
                ),
            ),
            ("classes", (&["class"][..], &[][..], &[][..])),
            (
                "class",
                (
                    &["methods", "lines"][..],
                    &["name", "filename", "line-rate", "branch-rate", "complexity"][..],
                    &[][..],
                ),
            ),
            ("methods", (&["method"][..], &[][..], &[][..])),
            (
                "method",
                (
                    &["lines"][..],
                    &["name", "signature", "line-rate", "branch-rate"][..],
                    &[][..],
                ),
            ),
            ("lines", (&["line"][..], &[][..], &[][..])),
            (
                "line",
                (
                    &["conditions"][..],
                    &["number", "hits"][..],
                    &["branch", "condition-coverage"][..],
                ),
            ),
        ]);
        let mut reader = Reader::from_str(&xml);
        let mut stack: Vec<String> = Vec::new();
        loop {
            let ev = reader.read_event().unwrap();
            let (name, attrs, empty) = match &ev {
                Event::Start(e) => (e.name().0.to_string(), e.attributes(), false),
                Event::Empty(e) => (e.name().0.to_string(), e.attributes(), true),
                Event::End(_) => {
                    stack.pop();
                    continue;
                }
                Event::Eof => break,
                _ => continue,
            };
            let (_, required, optional) = allowed
                .get(name.as_str())
                .unwrap_or_else(|| panic!("element <{name}> is not in the DTD"));
            if let Some(parent) = stack.last() {
                assert!(
                    allowed[parent.as_str()].0.contains(&name.as_str()),
                    "<{name}> may not appear in <{parent}>"
                );
            } else {
                assert_eq!(name, "coverage");
            }
            let have: Vec<String> = attrs.map(|a| a.unwrap().key.0.to_string()).collect();
            for r in *required {
                assert!(
                    have.iter().any(|h| h == r),
                    "<{name}> lacks required attribute {r}"
                );
            }
            for h in &have {
                assert!(
                    required.contains(&h.as_str()) || optional.contains(&h.as_str()),
                    "<{name}> has undeclared attribute {h}"
                );
            }
            if !empty {
                stack.push(name);
            }
        }
        assert!(stack.is_empty());
    }

    /// Each tier keeps its class; the run's totals count a path's line once.
    #[test]
    fn totals_count_a_file_in_two_tiers_once() {
        let xml = render(&fixture::overlap(), None, 0);
        assert_eq!(xml.matches("filename=\"/repo/app/shared.ts\"").count(), 2);
        assert!(xml.contains("<package name=\"frontend.local\""));
        assert!(xml.contains("<package name=\"backend.next\""));
        // shared.ts: 5 lines, all run by some tier; route.ts: 2 lines.
        // One branch block (`if (big)` on line 3), run on the server.
        assert!(
            xml.contains(
                "lines-covered=\"7\" lines-valid=\"7\" branches-covered=\"1\" branches-valid=\"1\""
            ),
            "{xml}"
        );
    }
}
