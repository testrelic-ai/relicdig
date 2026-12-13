// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! The model's answer is untrusted: parse it against the `suggestions.v1`
//! shape, drop what points at gaps the run doesn't have, and order the rest.

use std::collections::HashSet;

use rs_model::suggestions::{Dropped, Priority, Suggestion, SuggestionKind};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::gaps::Gap;

const MAX_TITLE: usize = 200;
const MAX_WHY: usize = 1_200;
const MAX_CODE: usize = 30_000;
const MAX_FILE: usize = 300;

/// The JSON Schema of the answer, as committed in `schema/suggestions.v1.json`
/// and sent as the structured-output format where the provider supports it.
pub fn answer_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "suggestions": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "title": { "type": "string", "description": "What the test checks, as its test title." },
                        "priority": { "type": "string", "enum": ["high", "medium", "low"] },
                        "kind": { "type": "string", "enum": ["browser", "api"] },
                        "file": { "type": "string", "description": "Where the test belongs, relative to the test folder." },
                        "new_file": { "type": "boolean" },
                        "why": { "type": "string", "description": "Why no current test reaches the gaps, and how this one does." },
                        "code": { "type": "string", "description": "The test code, ready to paste." },
                        "gaps": { "type": "array", "items": { "type": "string" }, "description": "Ids of every gap the test reaches, e.g. g1." }
                    },
                    "required": ["title", "priority", "kind", "file", "new_file", "why", "code", "gaps"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["suggestions"],
        "additionalProperties": false
    })
}

/// [`answer_schema`] rendered the way it is committed.
pub fn answer_schema_string() -> String {
    let mut s = serde_json::to_string_pretty(&answer_schema()).expect("schema serializes");
    s.push('\n');
    s
}

#[derive(Deserialize)]
struct RawAnswer {
    suggestions: Vec<Value>,
}

#[derive(Deserialize)]
struct RawSuggestion {
    title: String,
    priority: Priority,
    kind: SuggestionKind,
    file: String,
    #[serde(default)]
    new_file: bool,
    why: String,
    code: String,
    gaps: Vec<String>,
}

/// The checked answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// How many suggestions the model returned.
    pub returned: u32,
    pub suggestions: Vec<Suggestion>,
    pub dropped: Vec<Dropped>,
}

/// Find the JSON object in a model's text: as is, inside a ``` fence, or
/// between the first `{` and the last `}`.
fn json_text(text: &str) -> &str {
    let t = text.trim();
    if t.starts_with('{') {
        return t;
    }
    if let Some(start) = t.find("```") {
        let rest = &t[start + 3..];
        let rest = rest.split_once('\n').map(|(_, r)| r).unwrap_or(rest);
        if let Some(end) = rest.find("```") {
            return rest[..end].trim();
        }
    }
    match (t.find('{'), t.rfind('}')) {
        (Some(a), Some(b)) if b > a => &t[a..=b],
        _ => t,
    }
}

fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.len() <= max {
        return s.to_string();
    }
    let mut cut = max;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &s[..cut])
}

/// A safe relative path: `/` separators, no drive, no leading `/`, no `..`.
fn clean_file(file: &str) -> Option<String> {
    let f = file.trim().replace('\\', "/");
    let f = f.trim_start_matches("./").to_string();
    let bad = f.is_empty()
        || f.len() > MAX_FILE
        || f.starts_with('/')
        || f.contains(':')
        || f.split('/').any(|p| p == ".." || p.is_empty())
        || f.chars().any(char::is_control);
    (!bad).then_some(f)
}

/// Parse and check an answer. `Err` carries why the text is not valid
/// suggestions JSON (the caller asks once more, then gives up).
pub fn check(text: &str, gaps: &[Gap], max: u32) -> Result<Checked, String> {
    let raw: RawAnswer =
        serde_json::from_str(json_text(text)).map_err(|e| format!("not valid JSON: {e}"))?;
    let known: HashSet<&str> = gaps.iter().map(|g| g.id.as_str()).collect();
    let order: std::collections::HashMap<&str, usize> = gaps
        .iter()
        .enumerate()
        .map(|(i, g)| (g.id.as_str(), i))
        .collect();
    let returned = raw.suggestions.len() as u32;
    let mut kept: Vec<(usize, Suggestion)> = Vec::new();
    let mut dropped = Vec::new();
    for (i, v) in raw.suggestions.into_iter().enumerate() {
        let title_hint = v["title"].as_str().unwrap_or("(untitled)").to_string();
        let s: RawSuggestion = match serde_json::from_value(v) {
            Ok(s) => s,
            Err(e) => {
                dropped.push(Dropped {
                    title: clip(&title_hint, MAX_TITLE),
                    reason: format!("not in the suggestions.v1 shape: {e}"),
                    gaps: Vec::new(),
                });
                continue;
            }
        };
        let title = clip(&s.title, MAX_TITLE);
        let mut ids: Vec<String> = Vec::new();
        for g in &s.gaps {
            let g = g.trim().to_ascii_lowercase();
            if !ids.contains(&g) {
                ids.push(g);
            }
        }
        let unknown: Vec<String> = ids
            .iter()
            .filter(|g| !known.contains(g.as_str()))
            .cloned()
            .collect();
        let reason = if title.is_empty() {
            Some("it has no title".to_string())
        } else if s.code.trim().is_empty() {
            Some("it has no test code".to_string())
        } else if ids.is_empty() {
            Some("it names no gap".to_string())
        } else if !unknown.is_empty() {
            let last = gaps.last().map(|g| g.id.as_str()).unwrap_or("g0");
            Some(format!(
                "pointed at {} {}, but this run has only g1–{last}",
                if unknown.len() == 1 { "gap" } else { "gaps" },
                unknown.join(", ")
            ))
        } else {
            None
        };
        let Some(file) = clean_file(&s.file) else {
            dropped.push(Dropped {
                title,
                reason: "its file is not a relative path inside the test folder".into(),
                gaps: ids,
            });
            continue;
        };
        if let Some(reason) = reason {
            dropped.push(Dropped {
                title,
                reason,
                gaps: ids,
            });
            continue;
        }
        ids.sort_by_key(|g| order.get(g.as_str()).copied().unwrap_or(usize::MAX));
        kept.push((
            i,
            Suggestion {
                n: 0,
                title,
                priority: s.priority,
                kind: s.kind,
                file,
                new_file: s.new_file,
                why: clip(&s.why, MAX_WHY),
                code: clip(s.code.trim_end(), MAX_CODE)
                    .trim_start_matches('\n')
                    .to_string(),
                gaps: ids,
            },
        ));
    }
    kept.sort_by(|(ia, a), (ib, b)| {
        a.priority
            .cmp(&b.priority)
            .then(b.gaps.len().cmp(&a.gaps.len()))
            .then(ia.cmp(ib))
    });
    let mut suggestions: Vec<Suggestion> = Vec::new();
    for (_, mut s) in kept {
        if suggestions.len() as u32 >= max {
            dropped.push(Dropped {
                title: s.title,
                reason: format!("over the limit of {max} (`ai.max_suggestions`)"),
                gaps: s.gaps,
            });
            continue;
        }
        s.n = suggestions.len() as u32 + 1;
        suggestions.push(s);
    }
    Ok(Checked {
        returned,
        suggestions,
        dropped,
    })
}
