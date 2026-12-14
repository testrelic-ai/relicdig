// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `summary.md`: the pull-request comment body. Never contains source code,
//! only names and paths.

use std::fmt::Write as _;

use rd_model::{Results, TestStatus};

use crate::{failure_tier, gaps, one_line};

/// Hidden marker `publish` uses to find and update its own comment.
pub const MARKER: &str = "<!-- relicdig:summary -->";

/// Safe inside a Markdown table cell on GitHub, GitLab, Bitbucket and Azure DevOps.
fn cell(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('|', "\\|")
        .replace(['\n', '\r'], " ")
}

/// Render the summary. `report_url` links the full report when set.
/// What a pull request changes, for the comment `publish` posts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    /// Code lines the change adds or alters under the frontend and backend roots.
    pub lines_changed: usize,
    /// Of those, the lines a test ran.
    pub lines_covered: usize,
    /// Changed blocks no test reaches: (label, link).
    pub uncovered: Vec<(String, Option<String>)>,
    /// Titles of the tests that ran changed code.
    pub tests: Vec<String>,
    /// Said instead of the counts when the diff could not be read.
    pub note: Option<String>,
}

pub fn render(results: &Results, report_url: Option<&str>) -> String {
    render_comment(results, report_url, None)
}

/// The summary, with a pull request's change sections when given.
pub fn render_comment(
    results: &Results,
    report_url: Option<&str>,
    change: Option<&Change>,
) -> String {
    let mut o = String::new();
    o.push_str(MARKER);
    o.push('\n');
    let _ = writeln!(o, "### RelicDig · {}", cell(&results.run.project));
    o.push('\n');
    let _ = writeln!(o, "**{}**", one_line(results));
    o.push('\n');
    if let Some(c) = change {
        o.push_str("#### Changed code covered by E2E\n\n");
        match &c.note {
            Some(note) => {
                let _ = writeln!(o, "{}\n", cell(note));
            }
            None if c.lines_changed == 0 => {
                o.push_str("This change touches no measured frontend or backend code.\n\n");
            }
            None => {
                let pct = c.lines_covered as f64 * 100.0 / c.lines_changed as f64;
                let _ = writeln!(
                    o,
                    "{} of {} changed lines ran in a test ({pct:.0}%).\n",
                    c.lines_covered, c.lines_changed
                );
            }
        }
        if !c.uncovered.is_empty() {
            let _ = writeln!(o, "Changed code no test reaches ({}):\n", c.uncovered.len());
            for (label, link) in c.uncovered.iter().take(10) {
                match link {
                    Some(l) => {
                        let _ = writeln!(o, "- [`{}`]({l})", label.replace('`', "'"));
                    }
                    None => {
                        let _ = writeln!(o, "- `{}`", label.replace('`', "'"));
                    }
                }
            }
            if c.uncovered.len() > 10 {
                let _ = writeln!(o, "- … and {} more", c.uncovered.len() - 10);
            }
            o.push('\n');
        }
        if !c.tests.is_empty() {
            let _ = writeln!(
                o,
                "#### Tests that exercise this change ({})\n",
                c.tests.len()
            );
            for t in c.tests.iter().take(15) {
                let _ = writeln!(o, "- {}", cell(t));
            }
            if c.tests.len() > 15 {
                let _ = writeln!(o, "- … and {} more", c.tests.len() - 15);
            }
            o.push('\n');
        }
    }

    let failed: Vec<_> = results
        .tests
        .iter()
        .filter(|t| t.status.is_failure())
        .collect();
    if !failed.is_empty() {
        o.push_str("#### Failed tests\n\n| Test | Status | Points to | Error |\n| --- | --- | --- | --- |\n");
        for t in failed {
            let err = t
                .error
                .as_deref()
                .and_then(|e| e.lines().find(|l| !l.trim().is_empty()))
                .unwrap_or("");
            let mut err = cell(err.trim());
            if err.chars().count() > 140 {
                err = err.chars().take(139).collect::<String>() + "…";
            }
            let _ = writeln!(
                o,
                "| {} | {} | {} | {} |",
                cell(&t.title),
                t.status.as_str(),
                failure_tier(results, t),
                err
            );
        }
        o.push('\n');
    }

    let g = gaps(results);
    let total: usize = g.iter().map(|(_, bs)| bs.len()).sum();
    // A pull request's comment lists the changed code no test reaches instead.
    if total > 0 && change.is_none() {
        let _ = writeln!(o, "#### Code no E2E test reaches ({total} blocks)\n");
        for (f, block) in g
            .iter()
            .flat_map(|(f, bs)| bs.iter().map(move |b| (f, b)))
            .take(10)
        {
            let _ = writeln!(
                o,
                "- `{}:{}` {} ({})",
                f.path,
                block.start_line,
                cell(&block.name),
                f.tier.as_str()
            );
        }
        if total > 10 {
            let _ = writeln!(o, "- … and {} more", total - 10);
        }
        o.push('\n');
    }

    let skipped = results
        .tests
        .iter()
        .filter(|t| t.status == TestStatus::Skipped)
        .count();
    if skipped > 0 {
        let _ = writeln!(o, "{skipped} tests were skipped.\n");
    }
    if !results.warnings.is_empty() {
        let _ = writeln!(
            o,
            "<details><summary>{} warnings</summary>\n",
            results.warnings.len()
        );
        for w in &results.warnings {
            let _ = writeln!(o, "- `{}` {}", w.code, cell(&w.message));
        }
        o.push_str("\n</details>\n\n");
    }
    if let Some(url) = report_url {
        let _ = writeln!(o, "[Full report]({url})\n");
    }
    let _ = writeln!(
        o,
        "<sub>run {} · RelicDig {}</sub>",
        results.run.id, results.tool.version
    );
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    #[test]
    fn snapshot() {
        insta::assert_snapshot!(render(
            &fixture::results(),
            Some("https://ci.example/report")
        ));
    }

    #[test]
    fn pull_request_comment() {
        let change = Change {
            lines_changed: 12,
            lines_covered: 9,
            uncovered: vec![(
                "src/a.js:30 refund()".into(),
                Some("https://github.com/acme/web/blob/abc/src/a.js#L30".into()),
            )],
            tests: vec!["checkout › guest pays with card".into()],
            note: None,
        };
        insta::assert_snapshot!(render_comment(&fixture::results(), None, Some(&change)));
    }

    #[test]
    fn never_contains_source_code() {
        let md = render(&fixture::results(), None);
        assert!(md.starts_with(MARKER));
        assert!(!md.contains("function "));
    }
}
