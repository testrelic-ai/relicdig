// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! Static test discovery for `scan` (the `run` command asks the runner instead).
//!
//! Finds calls to `test`, `it`, `test.only`, `it.only` (and their skip/fixme
//! forms) and `describe` / `test.describe` titles; nesting is joined by ` › `.

use std::path::Path;

use serde::{Deserialize, Serialize};
use tree_sitter::Node;

use crate::{Lang, ScanError, parse};

/// A test found by reading the test files.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredTest {
    /// Path relative to the e2e root.
    pub file: String,
    pub line: u32,
    /// Describe titles and the test title, joined by ` › `.
    pub title: String,
}

/// `*.spec.*` / `*.test.*` with a JavaScript or TypeScript extension.
pub fn is_test_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lang = Lang::from_path(path);
    matches!(lang, Some(l) if l.is_js_family())
        && (name.contains(".spec.") || name.contains(".test."))
}

const TEST_CALLS: &[&str] = &[
    "test",
    "it",
    "test.only",
    "it.only",
    "test.skip",
    "it.skip",
    "test.fixme",
    "test.fail",
    "test.slow",
];
const DESCRIBE_CALLS: &[&str] = &[
    "describe",
    "describe.only",
    "describe.skip",
    "test.describe",
    "test.describe.only",
    "test.describe.skip",
    "test.describe.fixme",
    "test.describe.serial",
    "test.describe.parallel",
    "test.describe.serial.only",
    "test.describe.parallel.only",
];

fn string_arg<'a>(args: Node<'a>, src: &'a [u8]) -> Option<String> {
    let mut cursor = args.walk();
    let first = args.named_children(&mut cursor).next()?;
    let text = first.utf8_text(src).ok()?;
    match first.kind() {
        "string" => Some(text[1..text.len().saturating_sub(1).max(1)].to_string()),
        "template_string" if !text.contains("${") => {
            Some(text[1..text.len().saturating_sub(1).max(1)].to_string())
        }
        _ => None,
    }
}

fn visit(
    node: Node<'_>,
    src: &[u8],
    file: &str,
    titles: &mut Vec<String>,
    out: &mut Vec<DiscoveredTest>,
) {
    if node.kind() == "call_expression" {
        let callee = node
            .child_by_field_name("function")
            .and_then(|f| f.utf8_text(src).ok())
            .map(|t| t.split_whitespace().collect::<String>())
            .unwrap_or_default();
        let args = node.child_by_field_name("arguments");
        if let Some(args) = args {
            if DESCRIBE_CALLS.contains(&callee.as_str()) {
                let title = string_arg(args, src);
                if let Some(t) = &title {
                    titles.push(t.clone());
                }
                let mut cursor = args.walk();
                let kids: Vec<Node<'_>> = args.named_children(&mut cursor).collect();
                for k in kids {
                    visit(k, src, file, titles, out);
                }
                if title.is_some() {
                    titles.pop();
                }
                return;
            }
            if TEST_CALLS.contains(&callee.as_str()) {
                if let Some(t) = string_arg(args, src) {
                    let mut full = titles.clone();
                    full.push(t);
                    out.push(DiscoveredTest {
                        file: file.to_string(),
                        line: node.start_position().row as u32 + 1,
                        title: full.join(" › "),
                    });
                    return;
                }
            }
        }
    }
    let mut cursor = node.walk();
    let kids: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
    for k in kids {
        visit(k, src, file, titles, out);
    }
}

/// Tests declared in one file's text.
pub fn discover_in_source(
    file: &str,
    lang: Lang,
    text: &str,
) -> Result<Vec<DiscoveredTest>, ScanError> {
    let tree = parse(lang, text)?;
    let mut out = Vec::new();
    visit(
        tree.root_node(),
        text.as_bytes(),
        file,
        &mut Vec::new(),
        &mut out,
    );
    Ok(out)
}

/// Tests in every test file under `root` (respecting `.gitignore`, skipping `node_modules`).
pub fn discover_tests(root: &Path) -> Result<Vec<DiscoveredTest>, ScanError> {
    let mut files = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .require_git(false)
        .filter_entry(|e| {
            e.depth() == 0
                || !(e.file_type().is_some_and(|t| t.is_dir())
                    && matches!(
                        e.file_name().to_str(),
                        Some(
                            "node_modules" | "test-results" | "playwright-report" | ".relicstratum"
                        )
                    ))
        })
        .build();
    for entry in walker.flatten() {
        if entry.file_type().is_some_and(|t| t.is_file()) && is_test_file(entry.path()) {
            files.push(entry.into_path());
        }
    }
    files.sort();
    let mut out = Vec::new();
    for path in files {
        let text = std::fs::read_to_string(&path).map_err(|source| ScanError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let rel = crate::walk::rel_path(root, &path);
        let lang = Lang::from_path(&path).unwrap_or(Lang::JavaScript);
        out.extend(discover_in_source(&rel, lang, &text)?);
    }
    Ok(out)
}
