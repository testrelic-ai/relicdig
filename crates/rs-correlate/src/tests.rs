// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

use rs_collect::V8Range;
use rs_scan::{Lang, scan_source};

use super::*;

/// UTF-16 offset of the first occurrence of `needle` (plus `extra` bytes).
fn at(text: &str, needle: &str, extra: usize) -> u32 {
    let byte = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle} not found"))
        + extra;
    text[..byte].encode_utf16().count() as u32
}

fn utf16_len(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

fn func(name: &str, ranges: &[(u32, u32, u64)]) -> V8Function {
    V8Function {
        function_name: name.into(),
        ranges: ranges
            .iter()
            .map(|&(s, e, c)| V8Range {
                start_offset: s,
                end_offset: e,
                count: c,
            })
            .collect(),
        is_block_coverage: true,
    }
}

fn names(file: &ScannedFile, cov: &FileCoverage) -> Vec<String> {
    file.blocks
        .iter()
        .filter(|b| cov.blocks.contains(&b.id))
        .map(|b| b.name.clone())
        .collect()
}

/// `prefix` lets the same program be checked with non-ASCII text in front.
fn program(prefix: &str) -> String {
    format!(
        "const banner = '{prefix}';
function f(x) {{
  if (x) {{
    return 1;
  }}
  return 2;
}}
function g() {{
  return 3;
}}
f(1);
"
    )
}

/// What V8 reports after a reset, once `f(1)` ran: the module function shows
/// count 0 (lesson 3), `g` was never compiled so it is absent (lesson 4).
fn payload(text: &str) -> Vec<V8Function> {
    let f_start = at(text, "function f", 0);
    let then_start = at(text, "{\n    return 1;", 0);
    let then_end = at(text, "  }\n  return 2;", 3);
    let cont_start = then_end;
    let f_body_end = at(text, "return 2;\n}", 11);
    vec![
        func("", &[(0, utf16_len(text), 0)]),
        func(
            "f",
            &[
                (f_start, f_body_end, 1),
                (then_start, then_end, 1),
                (cont_start, f_body_end - 1, 0),
            ],
        ),
    ]
}

fn check(prefix: &str) {
    let text = program(prefix);
    let file = scan_source("api", "src/x.js", Lang::JavaScript, &text).unwrap();
    let cov = correlate_v8(&file, &text, &text, &payload(&text)).unwrap();
    assert_eq!(names(&file, &cov), ["f()", "if (x)"]);
    // L1 module code and closing lines are neutral; g's lines are misses
    // because g was never compiled.
    assert_eq!(cov.lines_hit, [2, 3, 4]);
    assert_eq!(cov.lines_miss, [6, 8, 9]);
}

#[test]
fn v8_painting_with_ascii_source() {
    check("shop");
}

#[test]
fn v8_offsets_are_utf16_code_units() {
    // Lesson 2: emoji (2 UTF-16 units, 4 bytes) and CJK (1 unit, 3 bytes) shift byte offsets.
    check("😀 日本語 ✓ 🛒🛒");
}

#[test]
fn utf16_table() {
    let t = utf16_to_byte("a😀b");
    assert_eq!(t, [0, 1, 1, 5, 6]);
}

#[test]
fn inner_ranges_override_outer_ones() {
    let text = "function h(a) {\n  if (a) {\n    x();\n  }\n}\n";
    let file = scan_source("api", "h.js", Lang::JavaScript, text).unwrap();
    let start = at(text, "{\n    x()", 0);
    let end = at(text, "  }\n}", 3);
    // Function ran once, branch not taken: the branch range (count 0) must win.
    let fns = vec![func("h", &[(0, utf16_len(text) - 1, 1), (start, end, 0)])];
    let cov = correlate_v8(&file, text, text, &fns).unwrap();
    assert_eq!(names(&file, &cov), ["h()"]);
    assert_eq!(cov.lines_hit, [1, 2]);
    assert_eq!(cov.lines_miss, [3]);
}

#[test]
fn source_mismatch_is_reported() {
    let text = "function a() { return 1; }\n";
    let file = scan_source("api", "a.js", Lang::JavaScript, text).unwrap();
    assert!(correlate_v8(&file, text, "function a() { return 2; }\n", &[]).is_err());
}

#[test]
fn untouched_file_is_all_misses() {
    let text = program("x");
    let file = scan_source("api", "src/x.js", Lang::JavaScript, &text).unwrap();
    let cov = nothing_ran(&file);
    assert!(cov.blocks.is_empty() && cov.lines_hit.is_empty());
    assert_eq!(cov.lines_miss, [2, 3, 4, 6, 8, 9]);
}

#[test]
fn frontend_lines_follow_their_block() {
    let text = "export function render() {\n  draw();\n}\nexport async function pay(n) {\n  if (!n) {\n    warn();\n    return;\n  }\n  send(n);\n}\nrender();\n";
    let file = scan_source("web", "app.js", Lang::JavaScript, text).unwrap();
    let render = file.blocks[0].id.clone();
    let pay = file.blocks[1].id.clone();
    let hits: HashSet<&str> = [render.as_str(), pay.as_str()].into_iter().collect();
    let cov = correlate_frontend(&file, &hits);
    // Lesson 7: `export function x() {` header lines belong to the function.
    assert_eq!(cov.lines_hit, [1, 2, 4, 5, 9]);
    assert_eq!(cov.lines_miss, [6, 7]);
}

#[test]
fn python_lines() {
    let text = "import os\n\ndef total(items):\n    if not items:\n        return 0\n    return sum(items)\n\nX = 1\n";
    let file = scan_source("api", "app.py", Lang::Python, text).unwrap();
    let cov = correlate_lines(&file, &[3, 4, 6]);
    assert_eq!(names(&file, &cov), ["total()"]);
    assert_eq!(cov.lines_hit, [3, 4, 6]);
    assert_eq!(cov.lines_miss, [5]);
}

// ---- transpiled backends (TypeScript through tsx and similar) ----

const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn vlq(v: i64, out: &mut String) {
    let mut x = if v < 0 { ((-v) << 1) | 1 } else { v << 1 };
    loop {
        let mut d = (x & 31) as usize;
        x >>= 5;
        if x > 0 {
            d |= 32;
        }
        out.push(B64[d] as char);
        if x == 0 {
            break;
        }
    }
}

fn b64(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |a, b| (a << 8) | *b as u32) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// A script with an inline map. `segs[line]` = (generated col, original line, original col).
fn with_map(js: &str, ts: &str, segs: &[Vec<(i64, i64, i64)>], content: Option<&str>) -> String {
    let mut mappings = String::new();
    let (mut pl, mut pc) = (0i64, 0i64);
    for (i, line) in segs.iter().enumerate() {
        if i > 0 {
            mappings.push(';');
        }
        let mut pg = 0i64;
        for (j, (g, l, c)) in line.iter().enumerate() {
            if j > 0 {
                mappings.push(',');
            }
            vlq(g - pg, &mut mappings);
            vlq(0, &mut mappings);
            vlq(l - pl, &mut mappings);
            vlq(c - pc, &mut mappings);
            pg = *g;
            pl = *l;
            pc = *c;
        }
    }
    let map = serde_json::json!({
        "version": 3, "sources": ["file:///repo/src/x.ts"], "names": [], "mappings": mappings,
        "sourcesContent": [content.unwrap_or(ts)],
    });
    format!(
        "{js}//# sourceMappingURL=data:application/json;base64,{}\n",
        b64(map.to_string().as_bytes())
    )
}

const TS: &str = "const banner: string = 'shop';
function f(x: number): number {
  if (x) {
    return 1;
  }
  return 2;
}
function g(): number {
  return 3;
}
f(1);
";

fn ts_segments() -> Vec<Vec<(i64, i64, i64)>> {
    vec![
        vec![(0, 0, 0)],
        vec![(0, 1, 0), (9, 1, 9), (11, 1, 11), (14, 1, 30)],
        vec![(2, 2, 2), (9, 2, 9)],
        vec![(4, 3, 4)],
        vec![(2, 4, 2)],
        vec![(2, 5, 2)],
        vec![(0, 6, 0)],
        vec![(0, 7, 0), (9, 7, 9), (13, 7, 21)],
        vec![(2, 8, 2)],
        vec![(0, 9, 0)],
        vec![(0, 10, 0)],
    ]
}

#[test]
fn typescript_through_an_inline_source_map() {
    let js = program("shop");
    let script = with_map(&js, TS, &ts_segments(), None);
    let file = scan_source("api", "src/x.ts", Lang::TypeScript, TS).unwrap();
    let cov = correlate_v8(&file, TS, &script, &payload(&script)).unwrap();
    assert_eq!(names(&file, &cov), ["f()", "if (x)"]);
    assert_eq!(cov.lines_hit, [2, 3, 4]);
    assert_eq!(cov.lines_miss, [6, 8, 9]);
}

#[test]
fn a_map_for_another_version_of_the_file_is_a_mismatch() {
    let js = program("shop");
    let script = with_map(&js, TS, &ts_segments(), Some("// older\n"));
    let file = scan_source("api", "src/x.ts", Lang::TypeScript, TS).unwrap();
    assert!(matches!(
        correlate_v8(&file, TS, &script, &payload(&script)),
        Err(CorrelateError::SourceMismatch { .. })
    ));
}

#[test]
fn base64_and_vlq_round_trip() {
    assert_eq!(remap::base64_decode("aGVsbG8=").unwrap(), b"hello");
    assert_eq!(remap::base64_decode("aGVsbG8").unwrap(), b"hello");
    let mut s = String::new();
    vlq(-17, &mut s);
    vlq(1000, &mut s);
    assert_eq!(s, "jBw+B");
}
