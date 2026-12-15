// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Parses frontend, backend and test files with tree-sitter into **blocks**,
//! the units the report counts, each with an ID that survives unrelated edits.
//!
//! Block kinds are functions, methods, callbacks and branches (if/else,
//! switch cases, catch clauses; Python if/elif/else, except and match cases;
//! C# if/else, switch sections and catch clauses).
//! Branch blocks are only created inside function-like blocks: module-level
//! code runs once at start-up and is neutral (see docs/decisions/0003).

mod cs;
pub mod directives;
pub mod discover;
mod generated;
mod js;
mod lines;
mod py;
pub mod walk;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

use rd_model::{BlockKind, FileRecord, Tier};
use serde::{Deserialize, Serialize};

pub use directives::Directives;
pub use discover::{DiscoveredTest, discover_csharp_tests, discover_tests};
pub use generated::eval_string_literals;
pub use lines::LineInfo;
pub use walk::{ScanOptions, ScanOutput, scan_dir};

/// Bumped whenever block extraction changes, to invalidate scan caches.
pub const SCANNER_VERSION: u32 = 3;

#[derive(thiserror::Error, Debug)]
pub enum ScanError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("tree-sitter could not parse {0}")]
    Parse(String),
    #[error("cannot load the {0} grammar")]
    Grammar(&'static str),
}

/// Source language, picked by file extension.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    JavaScript,
    TypeScript,
    Tsx,
    Python,
    CSharp,
}

impl Lang {
    /// `.js .jsx .mjs .cjs` → JavaScript (the grammar includes JSX), `.ts .mts .cts` →
    /// TypeScript, `.tsx` → TSX, `.py` → Python, `.cs` → C#. `.d.ts` files are not code.
    pub fn from_path(path: &Path) -> Option<Lang> {
        let name = path.file_name()?.to_str()?.to_ascii_lowercase();
        if name.ends_with(".d.ts") || name.ends_with(".d.mts") || name.ends_with(".d.cts") {
            return None;
        }
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "js" | "jsx" | "mjs" | "cjs" => Some(Lang::JavaScript),
            "ts" | "mts" | "cts" => Some(Lang::TypeScript),
            "tsx" => Some(Lang::Tsx),
            "py" => Some(Lang::Python),
            "cs" => Some(Lang::CSharp),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Lang::JavaScript => "javascript",
            Lang::TypeScript => "typescript",
            Lang::Tsx => "tsx",
            Lang::Python => "python",
            Lang::CSharp => "csharp",
        }
    }

    pub fn is_js_family(self) -> bool {
        matches!(self, Lang::JavaScript | Lang::TypeScript | Lang::Tsx)
    }

    fn grammar(self) -> tree_sitter::Language {
        match self {
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
        }
    }
}

/// How a C# expression body (`=> expr`) becomes a block body that holds the probe call.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BodyForm {
    /// `{ probe; return expr; }`: methods, operators and `get` accessors that return a value.
    Return,
    /// `{ probe; expr; }`: void members, constructors, setters and `throw` expressions.
    Statement,
    /// `{ get { probe; return expr; } }`: expression-bodied properties and indexers.
    Getter,
    /// A lambda. Whether it returns a value is not in the syntax, so `Return`
    /// is tried first and the C# compiler's errors decide (docs/decisions/0010).
    Lambda,
}

/// Where the counter call goes: the frontend's `__rd(f,b)`, or the probe call
/// in the instrumented copy of a .NET backend.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(tag = "at", rename_all = "snake_case")]
pub enum Counter {
    /// Insert `__rd(f,b);` at this byte (just after `{`, or after a case's `:`).
    AfterOpen { pos: usize },
    /// Brace-less body: insert `{__rd(f,b);` at `start` and `}` at `end`.
    Wrap { start: usize, end: usize },
    /// Expression-bodied arrow: insert `(__rd(f,b),` at `start` and `)` at `end`.
    Expr { start: usize, end: usize },
    /// C# expression body: `head_start..head_end` (a member's `=>`, or nothing
    /// for a lambda) becomes the opening of a block body and
    /// `tail_start..tail_end` (the member's `;`, or nothing) its closing.
    Body {
        head_start: usize,
        head_end: usize,
        tail_start: usize,
        tail_end: usize,
        form: BodyForm,
    },
    /// Not instrumented (Python, which is measured by coverage.py).
    None,
}

/// One block with everything the gateway and correlator need.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ScanBlock {
    pub id: String,
    pub kind: BlockKind,
    /// Display name, e.g. `handlePay()`, `Cart.total()`, `if (!number)`.
    pub name: String,
    /// Enclosing names joined by `/`, e.g. `CheckoutForm/handlePay/if (!number)`.
    pub qualified_name: String,
    pub ordinal: u32,
    pub start_line: u32,
    pub end_line: u32,
    pub start_byte: usize,
    pub end_byte: usize,
    /// Byte after the opening brace, where the frontend counter goes.
    pub body_open: Option<usize>,
    /// Byte of the first statement in the body, read for backend hits.
    pub probe: usize,
    /// Index of the enclosing block in [`ScannedFile::blocks`].
    pub parent: Option<usize>,
    pub counter: Counter,
}

/// A scanned file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ScannedFile {
    pub id: String,
    pub source: String,
    /// Path relative to the source's root folder, `/`-separated.
    pub path: String,
    pub lang: Lang,
    pub sha256: String,
    pub blocks: Vec<ScanBlock>,
    /// One entry per line; index 0 is line 1.
    pub lines: Vec<LineInfo>,
    /// `'use client'`, `'use server'` and `import 'server-only'` (JavaScript
    /// and TypeScript files).
    #[serde(default, skip_serializing_if = "Directives::is_empty")]
    pub directives: Directives,
    /// Set by [`ScannedFile::rescope`] when another role reports this file too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl ScannedFile {
    /// Lines that can be hit or missed, 1-based.
    pub fn code_lines(&self) -> Vec<u32> {
        self.lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.owner.is_some() && l.first_code.is_some())
            .map(|(i, _)| i as u32 + 1)
            .collect()
    }

    /// Give this file and its blocks the IDs of `scope` (e.g. `backend:next`):
    /// for a second copy of a file another role already reports, so the two
    /// copies count apart. See [`rd_model::file_id_scoped`].
    pub fn rescope(&mut self, scope: &str) {
        self.id = rd_model::file_id_scoped(&self.source, &self.path, Some(scope));
        for b in &mut self.blocks {
            b.id = rd_model::block_id_scoped(
                &self.source,
                &self.path,
                b.kind,
                &b.qualified_name,
                b.ordinal,
                Some(scope),
            );
        }
        self.scope = Some(scope.to_string());
    }

    /// The `results.json` record for this file.
    pub fn to_record(&self, tier: Tier, backend: Option<String>) -> FileRecord {
        FileRecord {
            id: self.id.clone(),
            tier,
            source: self.source.clone(),
            path: self.path.clone(),
            sha256: self.sha256.clone(),
            language: Some(self.lang.as_str().to_string()),
            backend,
            scope: self.scope.clone(),
            blocks: self
                .blocks
                .iter()
                .map(|b| rd_model::Block {
                    id: b.id.clone(),
                    kind: b.kind,
                    name: b.name.clone(),
                    start_line: b.start_line,
                    end_line: b.end_line,
                    parent: b.parent.map(|p| self.blocks[p].id.clone()),
                })
                .collect(),
            code_lines: self.code_lines(),
        }
    }
}

/// A block before IDs and ordinals are assigned.
pub(crate) struct Draft {
    pub kind: BlockKind,
    pub name: String,
    /// This block's part of the qualified name.
    pub qual_part: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub probe: usize,
    pub counter: Counter,
    pub parent: Option<usize>,
}

/// Collects drafts in document order, tracking the enclosing block.
pub(crate) struct Collector<'a> {
    pub src: &'a [u8],
    pub drafts: Vec<Draft>,
    pub stack: Vec<usize>,
    /// Served bundler output rather than an original file ([`scan_generated`]).
    pub generated: bool,
}

impl<'a> Collector<'a> {
    pub fn new(src: &'a [u8]) -> Self {
        Collector {
            src,
            drafts: Vec::new(),
            stack: Vec::new(),
            generated: false,
        }
    }

    pub fn text(&self, node: tree_sitter::Node<'_>) -> &'a str {
        node.utf8_text(self.src).unwrap_or("")
    }

    /// True when some enclosing block is a function, method or callback.
    pub fn in_function(&self) -> bool {
        self.stack
            .iter()
            .any(|&i| self.drafts[i].kind.is_function_like())
    }

    pub fn add(&mut self, mut d: Draft) -> usize {
        d.parent = self.stack.last().copied();
        self.drafts.push(d);
        self.drafts.len() - 1
    }
}

thread_local! {
    static PARSERS: RefCell<HashMap<Lang, tree_sitter::Parser>> = RefCell::new(HashMap::new());
}

fn parse(lang: Lang, text: &str) -> Result<tree_sitter::Tree, ScanError> {
    PARSERS.with(|cell| {
        let mut map = cell.borrow_mut();
        let parser = match map.entry(lang) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let mut p = tree_sitter::Parser::new();
                p.set_language(&lang.grammar())
                    .map_err(|_| ScanError::Grammar(lang.as_str()))?;
                e.insert(p)
            }
        };
        parser
            .parse(text, None)
            .ok_or_else(|| ScanError::Parse(lang.as_str().into()))
    })
}

/// Collapse whitespace and cut to `max` characters with an ellipsis.
pub(crate) fn short(text: &str, max: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > max {
        let mut s: String = collapsed.chars().take(max - 1).collect();
        s.push('…');
        s
    } else {
        collapsed
    }
}

/// Scan one file's text. `path` is relative to the source's root folder.
pub fn scan_source(
    source: &str,
    path: &str,
    lang: Lang,
    text: &str,
) -> Result<ScannedFile, ScanError> {
    scan_text(source, path, lang, text, false)
}

/// Scan JavaScript a bundler served, for the gateway. Like [`scan_source`],
/// but bundler helpers are not blocks (webpack's and Turbopack's export
/// getters) and compiled calls keep their original names: `(0, ns.useEffect)(…)`
/// gives `useEffect callback`, and a function in the props of a
/// `jsx`/`jsxDEV`/`createElement` call is `"{prop} callback"`, as the JSX
/// attribute is. Scans of original files never use this.
pub fn scan_generated(
    source: &str,
    path: &str,
    lang: Lang,
    text: &str,
) -> Result<ScannedFile, ScanError> {
    scan_text(source, path, lang, text, true)
}

fn scan_text(
    source: &str,
    path: &str,
    lang: Lang,
    text: &str,
    generated: bool,
) -> Result<ScannedFile, ScanError> {
    let tree = parse(lang, text)?;
    let src = text.as_bytes();
    let mut col = Collector::new(src);
    col.generated = generated;
    let mut comments = Vec::new();
    let mut found = Directives::default();
    match lang {
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => {
            js::collect(tree.root_node(), &mut col, &mut comments);
            found = directives::read(tree.root_node(), src);
        }
        Lang::Python => py::collect(tree.root_node(), &mut col, &mut comments),
        Lang::CSharp => cs::collect(tree.root_node(), &mut col, &mut comments),
    }
    comments.sort_unstable();

    let line_starts = lines::line_starts(src);
    let line_of = |byte: usize| -> u32 {
        match line_starts.binary_search(&byte) {
            Ok(i) => i as u32 + 1,
            Err(i) => i as u32,
        }
    };

    // Qualified names, ordinals and IDs, in document order.
    let mut quals: Vec<String> = Vec::with_capacity(col.drafts.len());
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut blocks = Vec::with_capacity(col.drafts.len());
    for d in &col.drafts {
        let qual = match d.parent {
            Some(p) => format!("{}/{}", quals[p], d.qual_part),
            None => d.qual_part.clone(),
        };
        let ordinal = {
            let n = seen.entry(qual.clone()).or_insert(0);
            let o = *n;
            *n += 1;
            o
        };
        let end_inclusive = d.end_byte.saturating_sub(1).max(d.start_byte);
        blocks.push(ScanBlock {
            id: rd_model::block_id(source, path, d.kind, &qual, ordinal),
            kind: d.kind,
            name: d.name.clone(),
            qualified_name: qual.clone(),
            ordinal,
            start_line: line_of(d.start_byte),
            end_line: line_of(end_inclusive),
            start_byte: d.start_byte,
            end_byte: d.end_byte,
            body_open: match d.counter {
                Counter::AfterOpen { pos } => Some(pos),
                _ => None,
            },
            probe: d.probe,
            parent: d.parent,
            counter: d.counter,
        });
        quals.push(qual);
    }

    let lines = lines::analyze(src, &line_starts, &blocks, &comments, lang);
    Ok(ScannedFile {
        id: rd_model::file_id(source, path),
        source: source.to_string(),
        path: path.to_string(),
        lang,
        sha256: rd_model::sha256_hex(src),
        blocks,
        lines,
        directives: found,
        scope: None,
    })
}

#[cfg(test)]
mod tests;
