// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Static test discovery for `scan` (the `run` command asks the runner instead).
//!
//! JavaScript and TypeScript: calls to `test`, `it`, `test.only`, `it.only`
//! (and their skip/fixme forms) and `describe` / `test.describe` titles;
//! nesting is joined by ` › `.
//!
//! C# (for `runner: dotnet`): methods marked as tests by NUnit (`[Test]`,
//! `[TestCase]`, `[TestCaseSource]`), xUnit (`[Fact]`, `[Theory]`) or MSTest
//! (`[TestMethod]`, `[DataTestMethod]`) in classes that are not abstract. The
//! title is `Class › Method`, or `Class › <display name>` when the attribute
//! gives one (`DisplayName`, `Description`, or MSTest's first argument).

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
    /// C# only: the method's fully qualified name as `dotnet test` filters it,
    /// `Namespace.Class.Method` (nested classes joined by `+`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_name: Option<String>,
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

/// A C# file outside `bin/` and `obj/`, which may hold test methods.
pub fn is_csharp_test_source(path: &Path) -> bool {
    Lang::from_path(path) == Some(Lang::CSharp)
        && !path
            .components()
            .any(|c| matches!(c.as_os_str().to_str(), Some("bin" | "obj")))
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
                        full_name: None,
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
    if lang == Lang::CSharp {
        let mut cx = CsCx {
            src: text.as_bytes(),
            file,
            namespace: Vec::new(),
            types: Vec::new(),
        };
        visit_cs(tree.root_node(), &mut cx, &mut out);
        return Ok(out);
    }
    visit(
        tree.root_node(),
        text.as_bytes(),
        file,
        &mut Vec::new(),
        &mut out,
    );
    Ok(out)
}

const CS_TEST_ATTRIBUTES: &[&str] = &[
    "Test",
    "TestCase",
    "TestCaseSource",
    "Fact",
    "Theory",
    "SkippableFact",
    "SkippableTheory",
    "TestMethod",
    "DataTestMethod",
];

struct CsCx<'a> {
    src: &'a [u8],
    file: &'a str,
    /// Namespace parts in scope.
    namespace: Vec<String>,
    /// Enclosing classes, outermost first, and whether any is abstract.
    types: Vec<(String, bool)>,
}

impl CsCx<'_> {
    fn text(&self, n: Node<'_>) -> &str {
        n.utf8_text(self.src).unwrap_or("")
    }
}

fn named(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

/// `NUnit.Framework.TestAttribute` → `Test`.
fn attribute_name(attr: Node<'_>, cx: &CsCx<'_>) -> String {
    let name = attr
        .child_by_field_name("name")
        .map(|n| cx.text(n))
        .unwrap_or("");
    let last = name.rsplit(['.', ':']).next().unwrap_or(name);
    let last = last.split('<').next().unwrap_or(last);
    last.strip_suffix("Attribute").unwrap_or(last).to_string()
}

/// `DisplayName = "..."`, `Description = "..."`, or a leading string argument.
fn display_name(attr: Node<'_>, cx: &CsCx<'_>) -> Option<String> {
    let args = named(attr)
        .into_iter()
        .find(|c| c.kind() == "attribute_argument_list")?;
    for (i, arg) in named(args)
        .into_iter()
        .filter(|a| a.kind() == "attribute_argument")
        .enumerate()
    {
        let parts = named(arg);
        let value = parts
            .iter()
            .find(|p| p.kind() == "string_literal" || p.kind() == "verbatim_string_literal");
        let Some(value) = value else { continue };
        let key = parts
            .iter()
            .find(|p| p.kind() == "identifier")
            .map(|k| cx.text(*k));
        let keyed = matches!(key, Some("DisplayName" | "Description"));
        // MSTest: [TestMethod("display name")]. NUnit's [TestCase("x")] passes data instead.
        let positional = key.is_none() && i == 0 && attribute_name(attr, cx) == "TestMethod";
        if keyed || positional {
            let t = cx.text(*value).trim_start_matches('@').trim_matches('"');
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn visit_cs(node: Node<'_>, cx: &mut CsCx<'_>, out: &mut Vec<DiscoveredTest>) {
    match node.kind() {
        "file_scoped_namespace_declaration" | "namespace_declaration" => {
            let name = node
                .child_by_field_name("name")
                .map(|n| cx.text(n).split_whitespace().collect::<String>())
                .unwrap_or_default();
            let parts = name.split('.').filter(|p| !p.is_empty()).count();
            cx.namespace
                .extend(name.split('.').filter(|p| !p.is_empty()).map(String::from));
            if node.kind() == "namespace_declaration" {
                for k in named(node) {
                    visit_cs(k, cx, out);
                }
                cx.namespace.truncate(cx.namespace.len() - parts);
            }
            // A file-scoped namespace covers the rest of the file, which follows
            // as siblings, so it stays in scope.
        }
        "class_declaration" | "record_declaration" => {
            let name = node
                .child_by_field_name("name")
                .map(|n| cx.text(n).to_string())
                .unwrap_or_default();
            let is_abstract = named(node)
                .into_iter()
                .any(|m| m.kind() == "modifier" && cx.text(m) == "abstract");
            cx.types.push((name, is_abstract));
            for k in named(node) {
                visit_cs(k, cx, out);
            }
            cx.types.pop();
        }
        "method_declaration" => {
            let attrs: Vec<Node<'_>> = named(node)
                .into_iter()
                .filter(|c| c.kind() == "attribute_list")
                .flat_map(named)
                .filter(|a| a.kind() == "attribute")
                .collect();
            let test_attr = attrs
                .iter()
                .find(|a| CS_TEST_ATTRIBUTES.contains(&attribute_name(**a, cx).as_str()));
            let abstract_type = cx.types.iter().any(|(_, a)| *a);
            let (Some(attr), false, Some(name)) = (
                test_attr,
                abstract_type || cx.types.is_empty(),
                node.child_by_field_name("name"),
            ) else {
                return;
            };
            let method = cx.text(name).to_string();
            let display = attrs
                .iter()
                .find_map(|a| display_name(*a, cx))
                .or_else(|| display_name(*attr, cx));
            let class = cx.types.last().map(|(n, _)| n.clone()).unwrap_or_default();
            let types: Vec<&str> = cx.types.iter().map(|(n, _)| n.as_str()).collect();
            let mut full = cx.namespace.join(".");
            if !full.is_empty() {
                full.push('.');
            }
            full.push_str(&types.join("+"));
            full.push('.');
            full.push_str(&method);
            out.push(DiscoveredTest {
                file: cx.file.to_string(),
                line: name.start_position().row as u32 + 1,
                title: format!("{class} › {}", display.unwrap_or(method)),
                full_name: Some(full),
            });
        }
        _ => {
            for k in named(node) {
                visit_cs(k, cx, out);
            }
        }
    }
}

/// JavaScript and TypeScript tests in every spec file under `root` (respecting
/// `.gitignore`, skipping `node_modules`, `bin` and `obj`).
pub fn discover_tests(root: &Path) -> Result<Vec<DiscoveredTest>, ScanError> {
    discover_tests_in(root, false)
}

/// [`discover_tests`] for `runner: dotnet`: C# test methods.
pub fn discover_csharp_tests(root: &Path) -> Result<Vec<DiscoveredTest>, ScanError> {
    discover_tests_in(root, true)
}

fn discover_tests_in(root: &Path, csharp: bool) -> Result<Vec<DiscoveredTest>, ScanError> {
    let mut files = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .require_git(false)
        .filter_entry(|e| {
            e.depth() == 0
                || !(e.file_type().is_some_and(|t| t.is_dir())
                    && matches!(
                        e.file_name().to_str(),
                        Some(
                            "node_modules"
                                | "test-results"
                                | "playwright-report"
                                | ".relicdig"
                                | "bin"
                                | "obj"
                        )
                    ))
        })
        .build();
    for entry in walker.flatten() {
        let is_file = entry.file_type().is_some_and(|t| t.is_file());
        let wanted = if csharp {
            is_csharp_test_source(entry.path())
        } else {
            is_test_file(entry.path())
        };
        if is_file && wanted {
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
