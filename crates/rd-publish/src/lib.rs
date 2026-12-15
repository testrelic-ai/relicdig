// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! CI and pull-request integration: which tests a change needs (`impact`),
//! the pull or merge request a CI job runs for, and the comment `publish`
//! keeps up to date on it.

pub mod ci;
pub mod diff;
pub mod impact;

pub use ci::Context;
pub use impact::{ChangedFile, Impact, Role};
pub use rd_report::markdown::{Change, MARKER};

/// The comment's change sections from an impact computed on the head's run.
pub fn change_section(impact: &Impact, link: &dyn Fn(&str, u32) -> Option<String>) -> Change {
    let mut uncovered: Vec<&impact::ChangedBlock> = impact.uncovered.iter().collect();
    uncovered.sort_by(|a, b| (a.path.as_str(), a.line).cmp(&(b.path.as_str(), b.line)));
    Change {
        lines_changed: impact.lines_changed,
        lines_covered: impact.lines_covered,
        uncovered: uncovered
            .into_iter()
            .map(|b| {
                (
                    format!("{}:{} {}", b.path, b.line, b.name),
                    link(&b.path, b.line),
                )
            })
            .collect(),
        tests: impact
            .changed
            .iter()
            .flat_map(|b| b.tests.iter())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .filter_map(|id| impact.selected.iter().find(|t| &t.id == id))
            .map(|t| t.title.clone())
            .collect(),
        note: None,
    }
}
