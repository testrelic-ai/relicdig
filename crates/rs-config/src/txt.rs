// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! The TXT config format: one `section.key = value` per line.
//!
//! `#` starts a comment (at the start of a line, or after whitespace outside
//! quotes); lists are comma-separated; list entries use an index
//! (`backend.0.runtime = node`); quotes are optional. Parsing builds a JSON
//! tree, which then goes through the same serde model as YAML and JSON.

use serde_json::{Map, Value};

use crate::locate::{Locator, txt_path};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxtError {
    pub line: usize,
    pub message: String,
}

/// Strip a trailing comment that starts with whitespace + `#`, outside quotes.
fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut prev_ws = true;
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '#' && prev_ws => return &line[..i],
            None => {}
        }
        prev_ws = c.is_whitespace();
    }
    line
}

fn unquote(v: &str) -> String {
    let v = v.trim();
    if v.len() >= 2
        && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')))
    {
        v[1..v.len() - 1].to_string()
    } else {
        v.to_string()
    }
}

/// Parse TXT into a JSON tree and a locator.
pub fn parse(text: &str) -> Result<(Value, Locator), TxtError> {
    let mut root = Value::Object(Map::new());
    let mut loc = Locator::default();
    for (n, raw) in text.lines().enumerate() {
        let line_no = n + 1;
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(TxtError {
                line: line_no,
                message: format!("expected `section.key = value`, found `{line}`"),
            });
        };
        let key = key.trim();
        if key.is_empty() || key.split('.').any(str::is_empty) {
            return Err(TxtError {
                line: line_no,
                message: format!("invalid key `{key}`"),
            });
        }
        let segs: Vec<&str> = key.split('.').collect();
        // record every prefix so errors on parents resolve to their first line
        for i in 1..=segs.len() {
            loc.insert(txt_path(&segs[..i].join(".")), line_no);
        }
        insert(&mut root, &segs, Value::String(unquote(value))).map_err(|message| TxtError {
            line: line_no,
            message,
        })?;
    }
    Ok((arrays_from_indices(root), loc))
}

fn insert(node: &mut Value, segs: &[&str], value: Value) -> Result<(), String> {
    let Value::Object(map) = node else {
        return Err(format!("`{}` is already set to a value", segs.join(".")));
    };
    let (first, rest) = segs.split_first().expect("non-empty key");
    if rest.is_empty() {
        if map.contains_key(*first) {
            return Err(format!("`{first}` is set more than once"));
        }
        map.insert((*first).to_string(), value);
        return Ok(());
    }
    let child = map
        .entry((*first).to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !child.is_object() {
        return Err(format!(
            "`{first}` is a value and cannot also have sub-keys"
        ));
    }
    insert(child, rest, value)
}

/// Objects whose keys are all non-negative integers become arrays, in index order.
fn arrays_from_indices(v: Value) -> Value {
    match v {
        Value::Object(map) => {
            let all_numeric = !map.is_empty() && map.keys().all(|k| k.parse::<usize>().is_ok());
            if all_numeric {
                let mut items: Vec<(usize, Value)> = map
                    .into_iter()
                    .map(|(k, v)| (k.parse::<usize>().unwrap_or(0), arrays_from_indices(v)))
                    .collect();
                items.sort_by_key(|(i, _)| *i);
                Value::Array(items.into_iter().map(|(_, v)| v).collect())
            } else {
                Value::Object(
                    map.into_iter()
                        .map(|(k, v)| (k, arrays_from_indices(v)))
                        .collect(),
                )
            }
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_tree_with_lists_and_indices() {
        let text = "# comment\nversion = 1\nproject = \"acme shop\"  # trailing\nbackend.0.runtime = node\nbackend.0.routes = /api, /auth\nbackend.1.runtime = python\nfrontend.proxy.upstream = http://127.0.0.1:3000/#hash\n";
        let (v, loc) = parse(text).unwrap();
        assert_eq!(v["version"], "1");
        assert_eq!(v["project"], "acme shop");
        assert_eq!(v["backend"][0]["runtime"], "node");
        assert_eq!(v["backend"][0]["routes"], "/api, /auth");
        assert_eq!(v["backend"][1]["runtime"], "python");
        assert_eq!(
            v["frontend"]["proxy"]["upstream"],
            "http://127.0.0.1:3000/#hash"
        );
        assert_eq!(loc.line("backend[1].runtime"), Some(6));
    }

    #[test]
    fn rejects_duplicates_and_conflicts() {
        assert_eq!(parse("a = 1\na = 2\n").unwrap_err().line, 2);
        assert!(parse("a = 1\na.b = 2\n").is_err());
        assert!(parse("just text\n").is_err());
    }
}
