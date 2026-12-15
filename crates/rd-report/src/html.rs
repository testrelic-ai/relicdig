// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The HTML report: a static folder that works offline from `file://`.
//!
//! `index.html` is the MIT report app from `assets/report/`; `data.js` sets
//! `window.RELICDIG_DATA` (loaded with a `<script>` tag, because browsers
//! block `fetch` from `file://`). Per-test coverage is stored as compact
//! block-index arrays. Above 50 MB of source, sources move to
//! `data/f_<index>.js`, loaded when a file is opened.

use std::collections::HashMap;
use std::path::Path;

use rd_model::Results;
use rd_model::suggestions::{SuggestStatus, SuggestionsFile};
use serde_json::{Value, json};

use crate::{Result, write};

/// The MIT report app.
pub const TEMPLATE: &str = include_str!("../../../assets/report/report.html");

/// Sources larger than this in total are split per file.
pub const SPLIT_BYTES: usize = 50 << 20;

pub struct HtmlInput<'a> {
    pub results: &'a Results,
    /// File ID -> source text. Empty when redacted.
    pub sources: HashMap<String, String>,
    pub redacted: bool,
    /// Data for the Impact view (from `relicdig impact`).
    pub impact: Option<Value>,
    /// `suggestions.json`, when the run has one.
    pub suggestions: Option<&'a SuggestionsFile>,
    /// The prompt behind it (`suggestions/prompt.md`); left out when redacted.
    pub prompt: Option<&'a str>,
    /// The configured model, for the "not set up yet" state.
    pub ai: Option<AiHint>,
}

/// The configured `ai` provider and model.
#[derive(Debug, Clone)]
pub struct AiHint {
    pub provider: String,
    pub model: String,
}

/// Largest prompt text embedded in the report.
const MAX_PROMPT: usize = 256 << 10;

fn suggest_data(input: &HtmlInput<'_>, file_idx: &HashMap<&str, usize>) -> Value {
    let hint = input
        .ai
        .as_ref()
        .map(|a| json!({ "provider": a.provider, "model": a.model }));
    let Some(s) = input.suggestions else {
        return json!({ "state": "none", "hint": hint });
    };
    let files = &input.results.files;
    let gaps: Vec<Value> = s
        .gaps
        .iter()
        .map(|g| {
            let fi = file_idx.get(g.file.as_str()).copied();
            let bi = fi.and_then(|fi| files[fi].blocks.iter().position(|b| b.id == g.block));
            json!({ "id": g.id, "f": fi, "b": bi })
        })
        .collect();
    let mut v = serde_json::to_value(s).unwrap_or(Value::Null);
    v["gaps"] = Value::Array(gaps);
    v["prompt"] = match input.prompt {
        Some(p) if !input.redacted => {
            let mut cut = p.len().min(MAX_PROMPT);
            while !p.is_char_boundary(cut) {
                cut -= 1;
            }
            Value::String(p[..cut].to_string())
        }
        _ => Value::Null,
    };
    let state = if s.status == SuggestStatus::Ok {
        "ok"
    } else {
        "failed"
    };
    json!({ "state": state, "hint": hint, "file": v })
}

/// The `window.RELICDIG_DATA` object. `src` is `None` when split or redacted.
pub fn data(input: &HtmlInput<'_>, split: bool) -> Value {
    let r = input.results;
    let file_idx: HashMap<&str, usize> = r
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.id.as_str(), i))
        .collect();
    let same = same_source(r);
    let files: Vec<Value> = r
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let block_idx: HashMap<&str, usize> = f.blocks.iter().enumerate().map(|(i, b)| (b.id.as_str(), i)).collect();
            let mut v = json!({
                "id": f.id, "tier": f.tier, "source": f.source, "path": f.path, "language": f.language, "backend": f.backend,
                "code": f.code_lines,
                "blocks": f.blocks.iter().map(|b| json!([
                    b.kind.as_str(), b.name, b.start_line, b.end_line,
                    b.parent.as_deref().and_then(|p| block_idx.get(p)).copied()
                ])).collect::<Vec<_>>(),
            });
            if let Some(j) = same[i] {
                v["same"] = json!(j);
            }
            v
        })
        .collect();
    let tests: Vec<Value> = r
        .tests
        .iter()
        .map(|t| {
            let cov: Vec<Value> = t
                .coverage
                .iter()
                .filter_map(|(fid, c)| {
                    let fi = *file_idx.get(fid.as_str())?;
                    let blocks: HashMap<&str, usize> = r.files[fi].blocks.iter().enumerate().map(|(i, b)| (b.id.as_str(), i)).collect();
                    let bidx: Vec<usize> = c.blocks.iter().filter_map(|b| blocks.get(b.as_str()).copied()).collect();
                    Some(json!([fi, bidx, c.lines_hit, c.lines_miss]))
                })
                .collect();
            json!({
                "id": t.id, "title": t.title, "file": t.file, "line": t.line, "project": t.project, "status": t.status,
                "duration_ms": t.duration_ms, "settled_ms": t.settled_ms, "settle_capped": t.settle_capped, "error": t.error,
                "trace_id": t.trace_id, "worker": t.worker, "requests": t.requests, "cov": cov,
            })
        })
        .collect();
    let src: Value = if input.redacted || split {
        Value::Null
    } else {
        let mut m = serde_json::Map::new();
        for (i, f) in r.files.iter().enumerate() {
            if same[i].is_some() {
                continue;
            }
            if let Some(s) = input.sources.get(&f.id) {
                m.insert(i.to_string(), Value::String(s.clone()));
            }
        }
        Value::Object(m)
    };
    json!({
        "v": 1, "tool": r.tool, "run": r.run, "sources": r.sources, "warnings": r.warnings,
        "files": files, "tests": tests, "src": src, "split": split && !input.redacted,
        "redacted": input.redacted, "impact": input.impact,
        "suggest": suggest_data(input, &file_idx),
        "generated_at": time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default(),
    })
}

/// For each file record, the index of an earlier record of the same file
/// (same source, path and content: one file in two tiers), whose source text
/// the report shares instead of holding it twice.
pub fn same_source(r: &Results) -> Vec<Option<usize>> {
    let mut first: HashMap<(&str, &str, &str), usize> = HashMap::new();
    r.files
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let k = (f.source.as_str(), f.path.as_str(), f.sha256.as_str());
            match first.get(&k) {
                Some(&j) => Some(j),
                None => {
                    first.insert(k, i);
                    None
                }
            }
        })
        .collect()
}

/// Write `index.html`, `data.js` and, when split, `data/f_<n>.js` into `dir`.
pub fn write_report(dir: &Path, input: &HtmlInput<'_>) -> Result<()> {
    let same = same_source(input.results);
    let total: usize = input
        .results
        .files
        .iter()
        .zip(&same)
        .filter(|(_, s)| s.is_none())
        .filter_map(|(f, _)| input.sources.get(&f.id))
        .map(String::len)
        .sum();
    let split = !input.redacted && total > SPLIT_BYTES;
    write(&dir.join("index.html"), TEMPLATE)?;
    let data = data(input, split);
    let mut js = String::from("window.RELICDIG_DATA = ");
    js.push_str(&serde_json::to_string(&data)?);
    js.push_str(";\n");
    write(&dir.join("data.js"), js)?;
    let data_dir = dir.join("data");
    if split {
        for (i, f) in input.results.files.iter().enumerate() {
            if same[i].is_some() {
                continue;
            }
            if let Some(s) = input.sources.get(&f.id) {
                let body = format!("window.__rdSrc({i}, {});\n", serde_json::to_string(s)?);
                write(&data_dir.join(format!("f_{i}.js")), body)?;
            }
        }
    } else if data_dir.is_dir() {
        let _ = std::fs::remove_dir_all(&data_dir);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    fn input(redacted: bool) -> (Results, HashMap<String, String>) {
        let r = fixture::results();
        let mut s = HashMap::new();
        if !redacted {
            s.insert(
                "f_fe".to_string(),
                "function render() {\n  draw();\n}\n".to_string(),
            );
        }
        (r, s)
    }

    #[test]
    fn data_is_compact_and_complete() {
        let (r, sources) = input(false);
        let d = data(
            &HtmlInput {
                results: &r,
                sources,
                redacted: false,
                impact: None,
                suggestions: None,
                prompt: None,
                ai: None,
            },
            false,
        );
        let cov = d["tests"][0]["cov"].as_array().unwrap();
        let fe = cov.iter().find(|c| c[0] == 0).unwrap();
        assert_eq!(fe, &json!([0, [0, 1], [1, 2, 5, 6, 7], [8, 9]]));
        let be = cov.iter().find(|c| c[0] == 1).unwrap();
        assert_eq!(be, &json!([1, [0], [1, 2, 3], [6, 7]]));
        assert_eq!(
            d["files"][0]["blocks"][0],
            json!(["function", "render()", 1, 3, null])
        );
        assert!(d["src"]["0"].as_str().unwrap().contains("render"));
    }

    #[test]
    fn redaction_drops_all_source() {
        let (r, sources) = input(false);
        let d = data(
            &HtmlInput {
                results: &r,
                sources,
                redacted: true,
                impact: None,
                suggestions: None,
                prompt: None,
                ai: None,
            },
            false,
        );
        assert!(d["src"].is_null());
        assert_eq!(d["redacted"], true);
        assert!(!serde_json::to_string(&d).unwrap().contains("draw()"));
    }

    #[test]
    fn writes_index_and_data() {
        let dir = tempfile::tempdir().unwrap();
        let (r, sources) = input(false);
        write_report(
            dir.path(),
            &HtmlInput {
                results: &r,
                sources,
                redacted: false,
                impact: None,
                suggestions: None,
                prompt: None,
                ai: None,
            },
        )
        .unwrap();
        let index = std::fs::read_to_string(dir.path().join("index.html")).unwrap();
        assert!(index.contains("<script src=\"data.js\"></script>"));
        assert!(
            !index.contains("http://") && !index.contains("https://fonts"),
            "no external requests"
        );
        let data = std::fs::read_to_string(dir.path().join("data.js")).unwrap();
        assert!(data.starts_with("window.RELICDIG_DATA = {"));
    }

    #[test]
    fn a_file_in_two_tiers_is_embedded_once() {
        let r = fixture::overlap();
        let mut sources = HashMap::new();
        for f in &r.files {
            sources.insert(f.id.clone(), format!("text of {}", f.path));
        }
        let d = data(
            &HtmlInput {
                results: &r,
                sources,
                redacted: false,
                impact: None,
                suggestions: None,
                prompt: None,
                ai: None,
            },
            false,
        );
        assert_eq!(d["files"][1]["same"], 0);
        assert!(d["files"][0].get("same").is_none());
        let src = d["src"].as_object().unwrap();
        assert_eq!(src.keys().collect::<Vec<_>>(), ["0", "2"]);
        assert_eq!(same_source(&r), [None, Some(0), None]);
    }
}
