// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

use rd_collect::V8Range;
use rd_scan::{Lang, scan_source};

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
    // What coverage.py reports for `total([1])` after a reset: the `def` line
    // ran at import, not now, and still reads hit because `total` ran.
    let cov = correlate_lines(&file, &[4, 6], &[1, 3, 4, 5, 6, 8]);
    assert_eq!(names(&file, &cov), ["total()"]);
    assert_eq!(cov.lines_hit, [3, 4, 6]);
    assert_eq!(cov.lines_miss, [5]);
    // Only the import ran (module-level code and `def` lines): nothing to show.
    assert!(correlate_lines(&file, &[1, 3, 8], &[1, 3, 4, 5, 6, 8]).is_empty());
}

// ---- Python: what the agent reported for calls into testdata/lines.py ----
// Recorded with testdata/record_lines.py (coverage.py 7.18 on CPython 3.14;
// the sys.monitoring, C and Python tracers reported the same lines).

const LINES_PY: &str = include_str!("testdata/lines.py");
const LINES_PAYLOADS: &str = include_str!("testdata/lines.payloads.json");

/// (call, blocks hit, lines hit, lines missed)
type Step = (String, Vec<String>, Vec<u32>, Vec<u32>);

/// Every recorded call, correlated.
fn python_steps() -> Vec<Step> {
    let file = scan_source("api", "lines.py", Lang::Python, LINES_PY).unwrap();
    let rec: serde_json::Value = serde_json::from_str(LINES_PAYLOADS).unwrap();
    rec["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| {
            let nums = |k: &str| -> Vec<u32> {
                step[k]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_u64().unwrap() as u32)
                    .collect()
            };
            let cov = correlate_lines(&file, &nums("executed"), &nums("executable"));
            (
                step["call"].as_str().unwrap().to_string(),
                names(&file, &cov),
                cov.lines_hit,
                cov.lines_miss,
            )
        })
        .collect()
}

fn step<'a>(steps: &'a [Step], call: &str) -> &'a Step {
    steps.iter().find(|s| s.0 == call).unwrap()
}

/// The lines from `lo` to `hi`.
fn within(lines: &[u32], lo: u32, hi: u32) -> Vec<u32> {
    lines
        .iter()
        .copied()
        .filter(|l| (lo..=hi).contains(l))
        .collect()
}

/// Per call, the source of every top-level function it touched, each line
/// marked `+` hit, `-` missed or blank for neutral.
#[test]
fn python_agent_payloads() {
    let file = scan_source("api", "lines.py", Lang::Python, LINES_PY).unwrap();
    let src: Vec<&str> = LINES_PY.lines().collect();
    let mut out = String::new();
    for (call, blocks, hit, miss) in python_steps() {
        out.push_str(&format!("{call}: [{}]\n", blocks.join(", ")));
        for b in file.blocks.iter().filter(|b| b.parent.is_none()) {
            let (lo, hi) = (b.start_line, b.end_line);
            if within(&hit, lo, hi).is_empty() {
                continue;
            }
            for l in lo..=hi {
                let mark = if hit.contains(&l) {
                    '+'
                } else if miss.contains(&l) {
                    '-'
                } else {
                    ' '
                };
                out.push_str(&format!("  {mark} {l:>2} {}\n", src[l as usize - 1]));
            }
        }
    }
    insta::assert_snapshot!(out);
}

#[test]
fn python_header_and_clause_lines() {
    let steps = python_steps();
    // `def decorated(x):` (L11) is hit because the function ran, though
    // coverage.py reports `def` lines only when the definition runs. The
    // docstring (L12), `else:` (L15) and `finally:` (L21) follow the next
    // line that ran; `except ValueError:` (L19) is a statement that did not run.
    let (_, blocks, hit, miss) = step(&steps, "decorated(1)");
    assert_eq!(blocks, &["decorated()", "if (x)"]);
    assert_eq!(
        within(hit, 10, 26),
        [11, 12, 13, 14, 15, 17, 18, 21, 22, 23, 24, 25]
    );
    assert_eq!(within(miss, 10, 26), [16, 19, 20]);
    // Running `outer` runs the `def inner()` statement, not `inner`.
    let (_, blocks, _, miss) = step(&steps, "outer()");
    assert_eq!(blocks, &["outer()"]);
    assert_eq!(within(miss, 29, 32), [30, 31]);
    assert_eq!(step(&steps, "outer()()").1, ["outer()", "inner()"]);
    // A one-line function runs on its header line.
    assert_eq!(step(&steps, "one()").1, ["one()"]);
    // A lambda on the line that creates it counts as run with that line
    // (line coverage can't tell them apart), even when it was never called.
    assert_eq!(
        step(&steps, "uses_lambda([])").1,
        ["uses_lambda()", "key()"]
    );
    // After an early return, a continuation line coverage.py does not report
    // (L52) follows the next statement, which did not run.
    let (_, _, hit, miss) = step(&steps, "early(True)");
    assert_eq!(within(hit, 47, 54), [47, 48, 49]);
    assert_eq!(within(miss, 47, 54), [50, 51, 52, 54]);
    let (_, blocks, hit, _) = step(&steps, "nothing");
    assert!(blocks.is_empty() && hit.is_empty());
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

/// A real `next build` (Turbopack, Next.js 16.5.1) server chunk: the route
/// handler's section and the sections after it on the same line, cut at a
/// section start, with its index map and the V8 coverage two tests recorded
/// (`raw/` of a RelicDig run against `next start`).
struct NextRoute {
    file: ScannedFile,
    disk: String,
    chunk: String,
    map: rd_srcmap::SourceMap,
    coverage: std::collections::BTreeMap<String, Vec<V8Function>>,
}

fn next_route() -> NextRoute {
    let disk = include_str!("testdata/next-route.ts").to_string();
    NextRoute {
        file: scan_source("web", "app/api/coupon/route.ts", Lang::TypeScript, &disk).unwrap(),
        chunk: include_str!("testdata/next-route-chunk.js").to_string(),
        map: rd_srcmap::SourceMap::parse(include_bytes!("testdata/next-route-chunk.js.map"))
            .unwrap(),
        coverage: serde_json::from_str(include_str!("testdata/next-route-coverage.json")).unwrap(),
        disk,
    }
}

#[test]
fn a_turbopack_server_chunk_maps_each_test_to_its_case() {
    let r = next_route();
    assert_eq!(r.map.sources[0], "../../../app/api/coupon/route.ts");
    let remap = MapRemap::new(&r.chunk, &r.map, &[0], &r.disk).unwrap();
    let run = |title: &str| {
        let paint = Painting::new(&r.chunk, &r.coverage[title]);
        correlate_mapped(&r.file, &paint, &remap)
    };
    let valid = run("coupon › valid coupon");
    assert_eq!(names(&r.file, &valid), ["POST()", "case 'SAVE10'"]);
    let expired = run("coupon › expired coupon");
    assert_eq!(names(&r.file, &expired), ["POST()", "case 'OLD5'"]);
    // Lines: the SAVE10 return ran in the first test only.
    let line = |needle: &str| r.disk[..r.disk.find(needle).unwrap()].lines().count() as u32 + 1;
    let save = line("percent: 10");
    assert!(valid.lines_hit.contains(&save) && expired.lines_miss.contains(&save));
    // Several scripts with the same file: the union.
    let mut both = valid.clone();
    merge(&mut both, expired);
    assert_eq!(
        names(&r.file, &both),
        ["POST()", "case 'SAVE10'", "case 'OLD5'"]
    );
    assert!(both.lines_hit.contains(&save) && !both.lines_miss.contains(&save));
}

#[test]
fn a_bundle_built_from_another_version_of_the_file_is_refused() {
    let r = next_route();
    let edited = r.disk.replace("SAVE10", "SAVE20");
    assert_eq!(
        MapRemap::new(&r.chunk, &r.map, &[0], &edited).unwrap_err(),
        RemapError::OtherSource
    );
    // CRLF and a byte order mark are the same text.
    let lf = r.disk.replace("\r\n", "\n");
    let crlf = format!("\u{feff}{}", lf.replace('\n', "\r\n"));
    let remap = MapRemap::new(&r.chunk, &r.map, &[0], &crlf).unwrap();
    let file = scan_source("web", "app/api/coupon/route.ts", Lang::TypeScript, &crlf).unwrap();
    let paint = Painting::new(&r.chunk, &r.coverage["coupon › valid coupon"]);
    assert_eq!(
        names(&file, &correlate_mapped(&file, &paint, &remap)),
        ["POST()", "case 'SAVE10'"]
    );
}

#[test]
fn one_file_byte_can_go_to_several_script_bytes() {
    // Two sections, one line: the same function emitted twice (as an
    // inliner would). A block runs when either copy ran.
    let disk = "export function f(a: number) {\n  return a + 1;\n}\n";
    let file = scan_source("web", "f.ts", Lang::TypeScript, disk).unwrap();
    let script = "function f(a){return a+1}function g(a){return a+1}";
    // `function f` and `return` of both copies map to the file's lines 1 and 2.
    let map = serde_json::json!({
        "version": 3, "sources": ["f.ts"], "names": [],
        "mappings": "AAAA,cACE,WADF,cACE"
    });
    let map = rd_srcmap::SourceMap::parse(map.to_string().as_bytes()).unwrap();
    let remap = MapRemap::new(script, &map, &[0], disk).unwrap();
    let probe = file.blocks[0].probe;
    assert_eq!(remap.to_generated(probe), [14, 39]);
    // Only the second copy ran.
    let second = func("g", &[(25, 51, 1)]);
    let c = correlate_mapped(&file, &Painting::new(script, &[second]), &remap);
    assert_eq!(names(&file, &c), ["f()"]);
}

#[test]
fn a_line_with_no_mapping_follows_its_block() {
    // Line 3 (`a,`, like a JSX closing tag) has no mapping; the function ran.
    let disk = "export function f(a: number) {\n  return g(\n    a,\n  );\n}\n";
    let file = scan_source("web", "f.ts", Lang::TypeScript, disk).unwrap();
    // Not the whole script, so the function's range is not the top level.
    let script = "function f(a){return g(a)};";
    let map = serde_json::json!({
        "version": 3, "sources": ["f.ts"], "names": [], "mappings": "AAAA,cACE"
    });
    let map = rd_srcmap::SourceMap::parse(map.to_string().as_bytes()).unwrap();
    let remap = MapRemap::new(script, &map, &[0], disk).unwrap();
    assert!(remap.maps_line(1) && !remap.maps_line(2));
    let ran = func("f", &[(0, 26, 1)]);
    let c = correlate_mapped(&file, &Painting::new(script, &[ran]), &remap);
    assert_eq!(c.lines_hit, [1, 2, 3]);
    let idle = func("f", &[(0, 26, 0)]);
    let c = correlate_mapped(&file, &Painting::new(script, &[idle]), &remap);
    assert_eq!(c.lines_miss, [1, 2, 3]);
}
