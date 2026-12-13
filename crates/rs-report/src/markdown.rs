// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! `summary.md`: the pull-request comment body. Never contains source code,
//! only names and paths.

use std::fmt::Write as _;

use rs_model::{Results, TestStatus};

use crate::{failure_tier, gaps, one_line};

/// Hidden marker `publish` uses to find and update its own comment.
pub const MARKER: &str = "<!-- relicstratum:summary -->";

/// Safe inside a Markdown table cell on GitHub, GitLab, Bitbucket and Azure DevOps.
fn cell(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('|', "\\|")
        .replace(['\n', '\r'], " ")
}

/// Render the summary. `report_url` links the full report when set.
pub fn render(results: &Results, report_url: Option<&str>) -> String {
    let mut o = String::new();
    o.push_str(MARKER);
    o.push('\n');
    let _ = writeln!(o, "### RelicStratum · {}", cell(&results.run.project));
    o.push('\n');
    let _ = writeln!(o, "**{}**", one_line(results));
    o.push('\n');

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
    if total > 0 {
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
        "<sub>run {} · RelicStratum {}</sub>",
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
    fn never_contains_source_code() {
        let md = render(&fixture::results(), None);
        assert!(md.starts_with(MARKER));
        assert!(!md.contains("function "));
    }
}
