// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! File-level directives that decide where a React Server Components module
//! runs: `'use client'` and `'use server'` at the top of the file, and an
//! `import 'server-only'`. Read for JavaScript and TypeScript files only.

use serde::{Deserialize, Serialize};
use tree_sitter::Node;

/// What a JavaScript or TypeScript file declares about where it runs.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Directives {
    /// `'use client'` in the directive prologue.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub use_client: bool,
    /// `'use server'` in the directive prologue (a file of server actions).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub use_server: bool,
    /// `import 'server-only'` anywhere at the top level.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub server_only: bool,
}

impl Directives {
    pub fn is_empty(&self) -> bool {
        *self == Directives::default()
    }
}

/// The text of a string literal node without its quotes.
fn string_value<'a>(node: Node<'_>, src: &'a [u8]) -> Option<&'a str> {
    let text = node.utf8_text(src).ok()?;
    let t = text.trim();
    let q = t.chars().next()?;
    (t.len() >= 2 && (q == '"' || q == '\'') && t.ends_with(q)).then(|| &t[1..t.len() - 1])
}

/// Read the directives from a parsed JavaScript or TypeScript file. The
/// directive prologue is the run of string-literal statements at the start
/// of the file (comments may come between them); anything else ends it.
pub fn read(root: Node<'_>, src: &[u8]) -> Directives {
    let mut out = Directives::default();
    let mut cursor = root.walk();
    let mut prologue = true;
    for child in root.named_children(&mut cursor) {
        match child.kind() {
            "comment" | "hash_bang_line" => {}
            "expression_statement" if prologue => {
                let lit = child
                    .named_child(0)
                    .filter(|n| n.kind() == "string" && child.named_child_count() == 1);
                match lit.and_then(|n| string_value(n, src)) {
                    Some("use client") => out.use_client = true,
                    Some("use server") => out.use_server = true,
                    Some(_) => {}
                    None => prologue = false,
                }
            }
            "import_statement" => {
                prologue = false;
                let bare = child.child_by_field_name("source").filter(|_| {
                    // `import 'server-only'` has no import clause.
                    let mut c = child.walk();
                    !child
                        .named_children(&mut c)
                        .any(|n| n.kind() == "import_clause")
                });
                if bare.and_then(|n| string_value(n, src)) == Some("server-only") {
                    out.server_only = true;
                }
            }
            _ => prologue = false,
        }
    }
    out
}
