// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Source maps (v3): find the map a script points at, decode its `mappings`
//! (an index map's `sections` come out as one flat map), look up where
//! generated code came from, tell what kind of path each source entry is,
//! and (for `frontend.keep_devtools_maps`) re-encode the map after counters
//! were inserted.
//!
//! Columns in source maps count UTF-16 code units; lines and columns are
//! 0-based. The format is small enough that a dependency would add more than
//! it saves.

use serde_json::Value;

/// Deepest nesting of index maps (an index map in a section) that is read.
const MAX_DEPTH: u32 = 8;

/// Most generated lines an index map may describe. A section's offset is a
/// plain number, so without a limit a few bytes could ask for any amount of
/// memory.
const MAX_LINES: usize = 1 << 22;

/// `(source index, original line, original column, name index)`.
pub type OrigPos = (u32, u32, u32, Option<u32>);

/// One mapping on a generated line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    /// Generated column (UTF-16 code units).
    pub gen_col: u32,
    pub orig: Option<OrigPos>,
}

/// A decoded source map.
///
/// An index map comes out flat: the sections' sources, contents and names
/// are concatenated in section order, and each section start becomes a
/// barrier that [`SourceMap::lookup`] and [`SourceMap::lookup_shifted`] do
/// not cross.
#[derive(Debug, Clone, Default)]
pub struct SourceMap {
    /// The `sources` entries. In a flattened index map each section's own
    /// `sourceRoot` is already applied.
    pub sources: Vec<String>,
    /// `sourceRoot` of a flat map. None for a flattened index map.
    pub source_root: Option<String>,
    /// `sourcesContent`, parallel to `sources` (None where missing).
    pub sources_content: Vec<Option<String>>,
    pub names: Vec<String>,
    /// Parallel to `sources`: listed in `ignoreList` (or the older
    /// `x_google_ignoreList`), i.e. code the bundler marks as not the app's.
    pub ignored: Vec<bool>,
    /// One entry per generated line, segments sorted by column.
    pub lines: Vec<Vec<Segment>>,
    /// Where each section of an index map starts, as sorted `(line, column)`.
    /// Empty for a flat map.
    barriers: Vec<(u32, u32)>,
    /// A flat v3 map with the other fields kept, for re-encoding: the JSON as
    /// read, or the flattened map for an index map.
    raw: Value,
}

/// A `sourceMappingURL` comment found in a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapComment {
    pub url: String,
    /// Byte range of the whole comment line (without its line break).
    pub start: usize,
    pub end: usize,
}

/// The last `//# sourceMappingURL=` (or legacy `//@`) comment, if any.
pub fn find_comment(js: &str) -> Option<MapComment> {
    for marker in ["//# sourceMappingURL=", "//@ sourceMappingURL="] {
        let mut from = js.len();
        while let Some(at) = js[..from].rfind(marker) {
            // Must start a line (after optional whitespace), or it is in a string.
            let line_start = js[..at].rfind('\n').map(|i| i + 1).unwrap_or(0);
            if js[line_start..at].trim().is_empty() {
                let url_start = at + marker.len();
                let end = js[url_start..]
                    .find(['\n', '\r'])
                    .map(|i| url_start + i)
                    .unwrap_or(js.len());
                let url = js[url_start..end].trim().to_string();
                if url.is_empty() {
                    return None;
                }
                return Some(MapComment {
                    url,
                    start: at,
                    end,
                });
            }
            from = at;
        }
    }
    None
}

fn b64_value(c: u8) -> Option<u32> {
    Some(match c {
        b'A'..=b'Z' => (c - b'A') as u32,
        b'a'..=b'z' => (c - b'a') as u32 + 26,
        b'0'..=b'9' => (c - b'0') as u32 + 52,
        b'+' | b'-' => 62,
        b'/' | b'_' => 63,
        _ => return None,
    })
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Decode standard or URL-safe base64, ignoring padding and whitespace.
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for &c in s.as_bytes() {
        if c == b'=' || c.is_ascii_whitespace() {
            continue;
        }
        acc = (acc << 6) | b64_value(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Standard base64 with padding.
pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn percent_decode_bytes(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|c| (*c as char).to_digit(16));
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if let (Some(hi), Some(lo)) = (hex(i + 1), hex(i + 2)) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Decode `%XX` escapes. A `%` without two hex digits stays as it is;
/// bytes that are not UTF-8 become U+FFFD.
pub fn percent_decode(s: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(s)).into_owned()
}

/// The bytes of a `data:` URL, base64 or percent-encoded.
pub fn data_url(url: &str) -> Option<Vec<u8>> {
    let rest = url.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    if meta.split(';').any(|p| p.eq_ignore_ascii_case("base64")) {
        base64_decode(payload)
    } else {
        Some(percent_decode_bytes(payload))
    }
}

/// Decode one segment's base64 VLQ fields. A value past 2^55 (no real map
/// comes near) makes the segment unreadable.
fn vlq_fields(seg: &str) -> Option<Vec<i64>> {
    let mut out = Vec::with_capacity(5);
    let mut value: i64 = 0;
    let mut shift = 0;
    for &c in seg.as_bytes() {
        let digit = i64::from(b64_value(c)?);
        // shift <= 50 here, so this stays below 2^56.
        value |= (digit & 31) << shift;
        if digit & 32 != 0 {
            shift += 5;
            if shift > 50 {
                return None;
            }
        } else {
            let negative = value & 1 == 1;
            let v = value >> 1;
            out.push(if negative { -v } else { v });
            value = 0;
            shift = 0;
        }
    }
    (shift == 0).then_some(out)
}

fn vlq_push(out: &mut String, v: i64) {
    let mut n = if v < 0 { ((-v) << 1) | 1 } else { v << 1 };
    loop {
        let mut digit = n & 31;
        n >>= 5;
        if n > 0 {
            digit |= 32;
        }
        out.push(B64[digit as usize] as char);
        if n == 0 {
            break;
        }
    }
}

/// Encode `mappings` from `(generated line, generated column, original)`
/// sorted by line and column.
fn encode_mappings(segments: impl IntoIterator<Item = (u32, u32, Option<OrigPos>)>) -> String {
    let mut out = String::new();
    let (mut src, mut oline, mut ocol, mut name) = (0i64, 0i64, 0i64, 0i64);
    let mut cur_line = 0u32;
    let mut prev_col = 0i64;
    let mut first_on_line = true;
    for (l, c, orig) in segments {
        while cur_line < l {
            out.push(';');
            cur_line += 1;
            prev_col = 0;
            first_on_line = true;
        }
        if !first_on_line {
            out.push(',');
        }
        first_on_line = false;
        vlq_push(&mut out, i64::from(c) - prev_col);
        prev_col = i64::from(c);
        if let Some((s, ol, oc, n)) = orig {
            vlq_push(&mut out, i64::from(s) - src);
            vlq_push(&mut out, i64::from(ol) - oline);
            vlq_push(&mut out, i64::from(oc) - ocol);
            src = i64::from(s);
            oline = i64::from(ol);
            ocol = i64::from(oc);
            if let Some(n) = n {
                vlq_push(&mut out, i64::from(n) - name);
                name = i64::from(n);
            }
        }
    }
    out
}

impl SourceMap {
    /// Parse a v3 source map, flat or index. An index map (`sections`) is
    /// flattened, nested index maps too; a section that points at a `url`
    /// instead of holding its `map` makes the whole map unreadable (None).
    pub fn parse(json: &[u8]) -> Option<SourceMap> {
        let text = std::str::from_utf8(json).ok()?;
        // Some servers prefix maps with `)]}'` to defeat JSON hijacking.
        let text = text.strip_prefix(")]}'").unwrap_or(text);
        let raw: Value = serde_json::from_str(text).ok()?;
        if raw.get("sections").is_some() {
            let mut map = SourceMap::index(&raw, 0)?;
            map.raw = map.flat_json(raw.get("file"));
            Some(map)
        } else {
            let mut map = SourceMap::flat(&raw)?;
            map.raw = raw;
            Some(map)
        }
    }

    /// A flat map or an index map, without `raw`.
    fn decode(value: &Value, depth: u32) -> Option<SourceMap> {
        if value.get("sections").is_some() {
            SourceMap::index(value, depth)
        } else {
            SourceMap::flat(value)
        }
    }

    /// An index map: each section's map is moved to the section's offset
    /// (its column applies to the section's first line only) and merged, and
    /// each section start becomes a barrier. The top-level `sources` that
    /// Turbopack writes next to `sections` is ignored.
    fn index(raw: &Value, depth: u32) -> Option<SourceMap> {
        if depth >= MAX_DEPTH {
            return None;
        }
        let sections = raw["sections"].as_array()?;
        let mut starts = Vec::with_capacity(sections.len());
        for section in sections {
            let offset = &section["offset"];
            let line = u32::try_from(offset["line"].as_u64()?).ok()?;
            let col = u32::try_from(offset["column"].as_u64()?).ok()?;
            starts.push((line, col));
        }
        let mut sorted = starts.clone();
        sorted.sort_unstable();
        let mut out = SourceMap::default();
        for (section, &start) in sections.iter().zip(&starts) {
            // A section ends where the next one starts.
            let end = sorted.get(sorted.partition_point(|&p| p <= start)).copied();
            let map = SourceMap::decode(section.get("map")?, depth + 1)?;
            out.append(map, start, end)?;
        }
        for line in &mut out.lines {
            line.sort_by_key(|s| s.gen_col);
        }
        out.barriers.sort_unstable();
        out.barriers.dedup();
        Some(out)
    }

    /// Add one section's map, which starts at `start`. Its mappings at or
    /// after `end` (the next section's start) are dropped. None when the map
    /// would need more than [`MAX_LINES`] lines.
    fn append(&mut self, map: SourceMap, start: (u32, u32), end: Option<(u32, u32)>) -> Option<()> {
        let src_base = u32::try_from(self.sources.len()).ok()?;
        let name_base = u32::try_from(self.names.len()).ok()?;
        let (n_sources, n_names) = (map.sources.len(), map.names.len());
        self.sources
            .extend((0..n_sources).map(|i| map.source_path(i).unwrap_or_default()));
        self.sources_content.extend(map.sources_content);
        self.ignored.extend(map.ignored);
        self.names.extend(map.names);
        let moved = |(line, col): (u32, u32)| -> Option<(u32, u32)> {
            let col = if line == 0 {
                start.1.checked_add(col)?
            } else {
                col
            };
            Some((start.0.checked_add(line)?, col))
        };
        let before_end = |p: (u32, u32)| end.is_none_or(|e| p < e);
        self.barriers.push(start);
        for barrier in map.barriers {
            let barrier = moved(barrier)?;
            if before_end(barrier) {
                self.barriers.push(barrier);
            }
        }
        'lines: for (i, segments) in map.lines.into_iter().enumerate() {
            for seg in segments {
                let (line, gen_col) = moved((u32::try_from(i).ok()?, seg.gen_col))?;
                if !before_end((line, gen_col)) {
                    break 'lines;
                }
                // An index past the section's own lists is unmapped, so it
                // cannot point into the next section's sources or names.
                let orig = seg.orig.and_then(|(src, oline, ocol, name)| {
                    if src as usize >= n_sources {
                        return None;
                    }
                    let name = name
                        .filter(|n| (*n as usize) < n_names)
                        .and_then(|n| name_base.checked_add(n));
                    Some((src_base.checked_add(src)?, oline, ocol, name))
                });
                let line = line as usize;
                if line >= MAX_LINES {
                    return None;
                }
                if self.lines.len() <= line {
                    self.lines.resize_with(line + 1, Vec::new);
                }
                self.lines[line].push(Segment { gen_col, orig });
            }
        }
        Some(())
    }

    /// This map as flat v3 JSON, for a flattened index map.
    fn flat_json(&self, file: Option<&Value>) -> Value {
        let mut o = serde_json::Map::new();
        o.insert("version".into(), 3.into());
        if let Some(file) = file {
            o.insert("file".into(), file.clone());
        }
        o.insert("sources".into(), self.sources.clone().into());
        if self.sources_content.iter().any(Option::is_some) {
            let contents = self.sources_content.iter().map(|c| match c {
                Some(c) => Value::String(c.clone()),
                None => Value::Null,
            });
            o.insert("sourcesContent".into(), contents.collect());
        }
        o.insert("names".into(), self.names.clone().into());
        let segments =
            self.lines.iter().enumerate().flat_map(|(line, segs)| {
                segs.iter().map(move |s| (line as u32, s.gen_col, s.orig))
            });
        o.insert("mappings".into(), encode_mappings(segments).into());
        let ignored: Vec<Value> = (0..self.ignored.len())
            .filter(|&i| self.ignored[i])
            .map(Value::from)
            .collect();
        if !ignored.is_empty() {
            o.insert("ignoreList".into(), ignored.into());
        }
        Value::Object(o)
    }

    /// A flat map, without `raw`.
    fn flat(raw: &Value) -> Option<SourceMap> {
        let strings = |key: &str| -> Vec<String> {
            raw[key]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|v| v.as_str().unwrap_or_default().to_string())
                        .collect()
                })
                .unwrap_or_default()
        };
        let sources = strings("sources");
        let names = strings("names");
        let mut sources_content: Vec<Option<String>> = raw["sourcesContent"]
            .as_array()
            .map(|a| a.iter().map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        sources_content.resize(sources.len(), None);
        let mut ignored = vec![false; sources.len()];
        for key in ["ignoreList", "x_google_ignoreList"] {
            let listed = raw[key].as_array().into_iter().flatten();
            for i in listed.filter_map(Value::as_u64) {
                if let Some(slot) = usize::try_from(i).ok().and_then(|i| ignored.get_mut(i)) {
                    *slot = true;
                }
            }
        }
        let source_root = raw["sourceRoot"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mappings = raw["mappings"].as_str()?;
        let mut lines = Vec::new();
        let (mut src, mut line, mut col, mut name) = (0i64, 0i64, 0i64, 0i64);
        // Running sums of VLQ deltas: checked, since a broken map can make
        // them overflow. A value outside u32 makes that position unmapped.
        let u32_of = |v: i64| u32::try_from(v).ok();
        for text_line in mappings.split(';') {
            let mut gen_col = 0i64;
            let mut segs = Vec::new();
            for seg in text_line.split(',').filter(|s| !s.is_empty()) {
                let f = vlq_fields(seg)?;
                if f.is_empty() {
                    continue;
                }
                gen_col = gen_col.checked_add(f[0])?;
                let orig = if f.len() >= 4 {
                    src = src.checked_add(f[1])?;
                    line = line.checked_add(f[2])?;
                    col = col.checked_add(f[3])?;
                    let n = if f.len() >= 5 {
                        name = name.checked_add(f[4])?;
                        Some(name)
                    } else {
                        None
                    };
                    match (u32_of(src), u32_of(line), u32_of(col)) {
                        (Some(s), Some(l), Some(c)) => Some((s, l, c, n.and_then(u32_of))),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(gen_col) = u32_of(gen_col) {
                    segs.push(Segment { gen_col, orig });
                }
            }
            segs.sort_by_key(|s| s.gen_col);
            lines.push(segs);
        }
        Some(SourceMap {
            sources,
            source_root,
            sources_content,
            names,
            ignored,
            lines,
            barriers: Vec::new(),
            raw: Value::Null,
        })
    }

    /// The columns `[from, to)` of the section that holds generated
    /// `(line, col)`, on that line. The whole line for a flat map.
    fn section_on_line(&self, line: u32, col: u32) -> (u32, u32) {
        let i = self.barriers.partition_point(|&b| b <= (line, col));
        let from = match i.checked_sub(1).map(|j| self.barriers[j]) {
            Some((l, c)) if l == line => c,
            _ => 0,
        };
        let to = match self.barriers.get(i) {
            Some(&(l, c)) if l == line => c,
            _ => u32::MAX,
        };
        (from, to)
    }

    /// Where generated `(line, col)` came from: the nearest mapping at or
    /// before it on the same line, else the first one after it on that line.
    /// In a flattened index map neither search leaves the section that holds
    /// `(line, col)`. Returns `(source index, original line, original column)`.
    pub fn lookup(&self, line: u32, col: u32) -> Option<(u32, u32, u32)> {
        let segs = self.lines.get(line as usize)?;
        let (from, to) = self.section_on_line(line, col);
        let first = segs.partition_point(|s| s.gen_col < from);
        let i = segs.partition_point(|s| s.gen_col <= col);
        let before = segs.get(first..i)?.iter().rev().find_map(|s| s.orig);
        let found = before.or_else(|| {
            segs.get(i..)?
                .iter()
                .take_while(|s| s.gen_col < to)
                .find_map(|s| s.orig)
        })?;
        Some((found.0, found.1, found.2))
    }

    /// Like [`SourceMap::lookup`], but from the nearest mapping at or before
    /// `col` on the line, moved on by the distance to it: exact for code the
    /// transform copied unchanged (TypeScript with its types stripped).
    /// None when the moved column would not fit (a broken map).
    pub fn lookup_shifted(&self, line: u32, col: u32) -> Option<(u32, u32, u32)> {
        let segs = self.lines.get(line as usize)?;
        let (from, _) = self.section_on_line(line, col);
        let first = segs.partition_point(|s| s.gen_col < from);
        let i = segs.partition_point(|s| s.gen_col <= col);
        let seg = segs
            .get(first..i)?
            .iter()
            .rev()
            .find(|s| s.orig.is_some())?;
        let (src, oline, ocol) = seg.orig.map(|(s, l, c, _)| (s, l, c))?;
        Some((src, oline, ocol.checked_add(col.checked_sub(seg.gen_col)?)?))
    }

    /// Whether source `index` is in the map's ignore list.
    pub fn is_ignored(&self, index: usize) -> bool {
        self.ignored.get(index).copied().unwrap_or(false)
    }

    /// The source entry with `sourceRoot` applied, as the map gives it.
    pub fn source_path(&self, index: usize) -> Option<String> {
        let s = self.sources.get(index)?;
        match &self.source_root {
            Some(root)
                if !s.contains("://")
                    && !s.starts_with('/')
                    && !s.as_bytes().get(1).is_some_and(|c| *c == b':') =>
            {
                Some(format!("{}/{}", root.trim_end_matches('/'), s))
            }
            _ => Some(s.clone()),
        }
    }

    /// Re-encode with every generated position moved by `shift`, which takes
    /// `(line, col)` in the old script and returns it in the new one.
    pub fn rewritten(&self, shift: impl Fn(u32, u32) -> (u32, u32)) -> Value {
        let mut moved: Vec<(u32, u32, Option<OrigPos>)> = Vec::new();
        for (line, segs) in self.lines.iter().enumerate() {
            for s in segs {
                let (l, c) = shift(line as u32, s.gen_col);
                moved.push((l, c, s.orig));
            }
        }
        moved.sort_by_key(|m| (m.0, m.1));
        let mut raw = self.raw.clone();
        raw["mappings"] = Value::String(encode_mappings(moved));
        raw
    }
}

/// What a source entry of a map points at. See [`classify_source`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceRef {
    /// An absolute path on disk, `/`-separated: from a `file://` URL
    /// (percent-decoded) or a Windows drive path such as `C:/app/page.tsx`.
    File(String),
    /// A path from the project folder the bundler ran in (`webpack://`,
    /// `webpack-internal:///`, `turbopack:///[project]/`), without a leading
    /// `./`, query or hash.
    ProjectRelative(String),
    /// Bundler code that is no file of the project: other
    /// `turbopack:///[…]/` roots such as `[turbopack]` and `[next]`, and
    /// webpack entries without a path (`webpack://_N_E/?6d5b`).
    Foreign,
    /// A path that starts with `/`: a POSIX path on disk or a URL path. The
    /// caller decides which.
    Absolute(String),
    /// Anything else, to be joined to the map's own URL or file path.
    Relative(String),
}

/// `C:/…`.
fn is_drive_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/'
}

/// The OS path of a `file://` URL, given what follows `file://`.
fn file_url_path(rest: &str) -> String {
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    let path = percent_decode(path);
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        // A file on another host is a UNC path.
        return format!("//{host}{path}");
    }
    match path.strip_prefix('/') {
        Some(p) if is_drive_path(p) => p.to_string(),
        _ => path,
    }
}

/// A module path from a webpack URL: query and hash cut off, `./` trimmed.
fn webpack_path(path: &str) -> SourceRef {
    let mut path = path.split(['?', '#']).next().unwrap_or_default();
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    if path.is_empty() {
        SourceRef::Foreign
    } else if is_drive_path(path) {
        SourceRef::File(path.to_string())
    } else if path.starts_with('/') {
        SourceRef::Absolute(path.to_string())
    } else {
        SourceRef::ProjectRelative(path.to_string())
    }
}

/// What kind of path a map's source entry is. Pass it
/// [`SourceMap::source_path`], so `sourceRoot` is applied. Backslashes are
/// read as `/`.
pub fn classify_source(source: &str) -> SourceRef {
    let s = source.replace('\\', "/");
    if s.get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
    {
        return SourceRef::File(file_url_path(&s[7..]));
    }
    if let Some(rest) = s.strip_prefix("webpack://") {
        // `webpack://<namespace>/<path>`; the namespace may be empty.
        return webpack_path(rest.split_once('/').map_or("", |(_, p)| p));
    }
    if let Some(rest) = s.strip_prefix("webpack-internal:///") {
        // `webpack-internal:///(<layer>)/<path>`; Next.js adds the layer.
        let path = match rest.strip_prefix('(') {
            Some(r) => r.split_once(")/").map_or("", |(_, p)| p),
            None => rest,
        };
        return webpack_path(path);
    }
    if let Some(rest) = s.strip_prefix("turbopack://") {
        return match rest.strip_prefix("/[project]/") {
            Some(path) if !path.is_empty() => SourceRef::ProjectRelative(path.to_string()),
            _ => SourceRef::Foreign,
        };
    }
    if is_drive_path(&s) {
        SourceRef::File(s)
    } else if s.starts_with('/') {
        SourceRef::Absolute(s)
    } else {
        SourceRef::Relative(s)
    }
}

/// Byte offset where each line starts.
pub fn line_starts(text: &str) -> Vec<usize> {
    let mut v = vec![0];
    v.extend(
        text.bytes()
            .enumerate()
            .filter(|(_, b)| *b == b'\n')
            .map(|(i, _)| i + 1),
    );
    v
}

/// `(line, UTF-16 column)` of a byte offset.
pub fn position(text: &str, starts: &[usize], byte: usize) -> (u32, u32) {
    let byte = byte.min(text.len());
    let line = match starts.binary_search(&byte) {
        Ok(l) => l,
        Err(l) => l - 1,
    };
    let start = starts[line];
    let col: usize = text
        .get(start..byte)
        .map(|s| s.chars().map(char::len_utf16).sum())
        .unwrap_or(byte - start);
    (line as u32, col as u32)
}

/// Byte offset of `(line, UTF-16 column)`, clamped to the line.
pub fn byte_at(text: &str, starts: &[usize], line: u32, col: u32) -> Option<usize> {
    let start = *starts.get(line as usize)?;
    let end = starts
        .get(line as usize + 1)
        .map(|e| e - 1)
        .unwrap_or(text.len());
    let mut units = 0u32;
    for (i, ch) in text.get(start..end)?.char_indices() {
        if units >= col {
            return Some(start + i);
        }
        units += ch.len_utf16() as u32;
    }
    Some(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vlq_round_trip() {
        for v in [0i64, 1, -1, 15, 16, -16, 1000, -123456] {
            let mut s = String::new();
            vlq_push(&mut s, v);
            assert_eq!(vlq_fields(&s), Some(vec![v]), "{v} -> {s}");
        }
    }

    #[test]
    fn base64_round_trip() {
        for s in ["", "a", "ab", "abc", "abcd", "{\"version\":3}"] {
            assert_eq!(
                base64_decode(&base64_encode(s.as_bytes())).as_deref(),
                Some(s.as_bytes())
            );
        }
    }

    #[test]
    fn finds_the_last_line_comment_only() {
        let js = "const s = '//# sourceMappingURL=nope.map';\nf();\n//# sourceMappingURL=data:application/json;base64,e30=\n";
        let c = find_comment(js).unwrap();
        assert_eq!(c.url, "data:application/json;base64,e30=");
        assert_eq!(
            &js[c.start..c.end],
            "//# sourceMappingURL=data:application/json;base64,e30="
        );
        assert_eq!(find_comment("x = '//# sourceMappingURL=a.map'"), None);
    }

    #[test]
    fn data_urls() {
        assert_eq!(
            data_url("data:application/json;charset=utf-8;base64,e30=").unwrap(),
            b"{}"
        );
        assert_eq!(data_url("data:application/json,%7B%7D").unwrap(), b"{}");
    }

    #[test]
    fn percent_decoding_keeps_what_is_not_an_escape() {
        assert_eq!(percent_decode("a%20b%5Bc%5d"), "a b[c]");
        // A `%` before a multi-byte character, a sign, or the end.
        assert_eq!(percent_decode("%aé%+1%4"), "%aé%+1%4");
        assert_eq!(percent_decode("%C3%A9%FF"), "é\u{fffd}");
    }

    #[test]
    fn classify_sources() {
        use SourceRef::{Absolute, File, Foreign, ProjectRelative, Relative};
        let s = |s: &str| s.to_string();
        let cases = [
            // Turbopack `next dev`: file URLs, percent-encoded.
            (
                "file:///C:/work/shop/app/page.tsx",
                File(s("C:/work/shop/app/page.tsx")),
            ),
            (
                "file:///home/me/shop/app/a%20b.tsx",
                File(s("/home/me/shop/app/a b.tsx")),
            ),
            (
                "file:///C:/shop/app/Cart.tsx/__nextjs-internal-proxy.mjs%20%7B%20server%20%3D%3E%20%22%5Bproject%5D/app/Cart.tsx%22%20%7D",
                File(s(
                    r#"C:/shop/app/Cart.tsx/__nextjs-internal-proxy.mjs { server => "[project]/app/Cart.tsx" }"#,
                )),
            ),
            ("FILE:///C:/x/a.ts?v=1#top", File(s("C:/x/a.ts"))),
            ("file://localhost/C:/x/a.ts", File(s("C:/x/a.ts"))),
            ("file://server/share/a.ts", File(s("//server/share/a.ts"))),
            // webpack, and Next.js `--webpack`.
            (
                "webpack://react-webpack-probe/./src/App.tsx?",
                ProjectRelative(s("src/App.tsx")),
            ),
            (
                "webpack://_N_E/./app/Cart.tsx",
                ProjectRelative(s("app/Cart.tsx")),
            ),
            (
                "webpack:///./src/a.js?1234#x",
                ProjectRelative(s("src/a.js")),
            ),
            (
                "webpack://ns/../shared/a.ts",
                ProjectRelative(s("../shared/a.ts")),
            ),
            ("webpack://_N_E/?6d5b", Foreign),
            ("webpack://ns", Foreign),
            ("webpack://ns/C:/x/a.ts", File(s("C:/x/a.ts"))),
            (
                "webpack-internal:///(app-pages-browser)/./app/Cart.tsx",
                ProjectRelative(s("app/Cart.tsx")),
            ),
            (
                "webpack-internal:///./src/index.js",
                ProjectRelative(s("src/index.js")),
            ),
            // Turbopack `next build`.
            (
                "turbopack:///[project]/app/page.tsx",
                ProjectRelative(s("app/page.tsx")),
            ),
            (
                "turbopack:///[turbopack]/browser/runtime/base/runtime-base.ts",
                Foreign,
            ),
            ("turbopack:///[next]/entry/app-entry.tsx", Foreign),
            ("turbopack:///[project]/", Foreign),
            ("turbopack:///app/a.js", Foreign),
            // Paths.
            (
                r"C:\work\shop\app\Cart.tsx",
                File(s("C:/work/shop/app/Cart.tsx")),
            ),
            (
                "/home/me/shop/app/Cart.tsx",
                Absolute(s("/home/me/shop/app/Cart.tsx")),
            ),
            ("/@fs/C:/x/a.ts", Absolute(s("/@fs/C:/x/a.ts"))),
            (
                "../../../../app/page.tsx",
                Relative(s("../../../../app/page.tsx")),
            ),
            ("src/a.ts", Relative(s("src/a.ts"))),
            ("C:a.ts", Relative(s("C:a.ts"))),
            (
                "https://cdn.example.com/a.js",
                Relative(s("https://cdn.example.com/a.js")),
            ),
        ];
        for (source, want) in cases {
            assert_eq!(classify_source(source), want, "{source}");
        }

        // With sourceRoot applied first.
        let m = SourceMap::parse(
            br#"{"version":3,"sourceRoot":"webpack://shop/","sources":["./src/a.ts"],"mappings":""}"#,
        )
        .unwrap();
        assert_eq!(
            classify_source(&m.source_path(0).unwrap()),
            ProjectRelative(s("src/a.ts"))
        );
    }

    #[test]
    fn decode_lookup_and_rewrite() {
        // a.js line 0: col 0 -> src 0 (0,0); col 4 -> (0,4); line 1: col 2 -> (2,0)
        let map = br#"{"version":3,"sources":["a.ts"],"names":[],"mappings":"AAAA,IAAI;EAEJ"}"#;
        let m = SourceMap::parse(map).unwrap();
        assert_eq!(m.lookup(0, 0), Some((0, 0, 0)));
        assert_eq!(m.lookup(0, 6), Some((0, 0, 4)));
        assert_eq!(
            m.lookup(1, 1),
            Some((0, 2, 0)),
            "first mapping after on the line"
        );
        assert_eq!(m.lookup(1, 9), Some((0, 2, 0)));
        assert_eq!(m.lookup(5, 0), None);
        let same = m.rewritten(|l, c| (l, c));
        assert_eq!(same["mappings"], "AAAA,IAAI;EAEJ");
        let shifted = SourceMap::parse(
            serde_json::to_string(&m.rewritten(|l, c| (l + 1, c + 3)))
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(shifted.lookup(1, 3), Some((0, 0, 0)));
        assert_eq!(shifted.lookup(2, 5), Some((0, 2, 0)));
        assert_eq!(shifted.sources, vec!["a.ts".to_string()]);
    }

    #[test]
    fn utf16_positions() {
        let text = "a\n😀b\nc";
        let starts = line_starts(text);
        assert_eq!(position(text, &starts, 2), (1, 0));
        // after the emoji: 4 bytes, 2 UTF-16 units
        assert_eq!(position(text, &starts, 6), (1, 2));
        assert_eq!(byte_at(text, &starts, 1, 2), Some(6));
        assert_eq!(byte_at(text, &starts, 2, 0), Some(8));
        assert_eq!(byte_at(text, &starts, 1, 99), Some(7));
    }

    #[test]
    fn source_root_applies_to_relative_sources() {
        let m = SourceMap::parse(
            br#"{"version":3,"sourceRoot":"/src/","sources":["a.ts","/abs/b.ts","webpack://x/c.ts"],"mappings":""}"#,
        )
        .unwrap();
        assert_eq!(m.source_path(0).as_deref(), Some("/src/a.ts"));
        assert_eq!(m.source_path(1).as_deref(), Some("/abs/b.ts"));
        assert_eq!(m.source_path(2).as_deref(), Some("webpack://x/c.ts"));
    }

    fn seg(gen_col: u32, orig: Option<OrigPos>) -> Segment {
        Segment { gen_col, orig }
    }

    /// Re-encode `m` unchanged and parse the result.
    fn reparsed(m: &SourceMap) -> (Value, SourceMap) {
        let flat = m.rewritten(|l, c| (l, c));
        let again = SourceMap::parse(&serde_json::to_vec(&flat).unwrap()).unwrap();
        (flat, again)
    }

    #[test]
    fn index_maps_are_flattened() {
        // Section 0 at line 1, column 4, with its own sourceRoot and only one
        // of its two contents; section 1 at line 3 with an older-style ignore
        // list. The top-level `sources: []` is what Turbopack writes.
        let m = SourceMap::parse(
            br#"{"version":3,"file":"out.js","sources":[],"sections":[
              {"offset":{"line":1,"column":4},"map":{"version":3,"sourceRoot":"src/",
                "sources":["a.ts","b.ts"],"sourcesContent":["a"],"names":["x","y"],
                "mappings":"AAAAA,EAAEC;ACAA"}},
              {"offset":{"line":3,"column":0},"map":{"version":3,"sources":["lib.js"],
                "names":["z"],"mappings":"AAAAA","x_google_ignoreList":[0]}}]}"#,
        )
        .unwrap();
        assert_eq!(m.sources, ["src/a.ts", "src/b.ts", "lib.js"]);
        assert_eq!(m.source_root, None);
        assert_eq!(m.source_path(0).as_deref(), Some("src/a.ts"));
        assert_eq!(m.sources_content, [Some("a".to_string()), None, None]);
        assert_eq!(m.names, ["x", "y", "z"]);
        assert_eq!(m.ignored, [false, false, true]);
        assert!(m.lines[0].is_empty());
        // The offset's column applies to the section's first line only.
        assert_eq!(
            m.lines[1],
            [
                seg(4, Some((0, 0, 0, Some(0)))),
                seg(6, Some((0, 0, 2, Some(1))))
            ]
        );
        assert_eq!(m.lines[2], [seg(0, Some((1, 0, 2, None)))]);
        // Source and name indexes are moved past the earlier sections'.
        assert_eq!(m.lines[3], [seg(0, Some((2, 0, 0, Some(2))))]);
        assert_eq!(m.lookup(1, 7), Some((0, 0, 2)));
        assert_eq!(m.lookup(2, 5), Some((1, 0, 2)));

        // Re-encoding gives a flat map with the same content.
        let (flat, again) = reparsed(&m);
        assert!(flat.get("sections").is_none());
        assert_eq!(flat["file"], "out.js");
        assert_eq!(flat["sourcesContent"], serde_json::json!(["a", null, null]));
        assert_eq!(flat["ignoreList"], serde_json::json!([2]));
        assert_eq!(again.sources, m.sources);
        assert_eq!(again.sources_content, m.sources_content);
        assert_eq!(again.names, m.names);
        assert_eq!(again.ignored, m.ignored);
        assert_eq!(again.lines, m.lines);
    }

    #[test]
    fn section_starts_are_barriers() {
        // Three sections on line 0, as in production chunks. The middle one
        // is module wrapper code: one unmapped segment and no sources.
        let m = SourceMap::parse(
            br#"{"version":3,"sections":[
              {"offset":{"line":0,"column":0},"map":{"version":3,"sources":["a.ts"],"mappings":"AAAA,EAAE"}},
              {"offset":{"line":0,"column":10},"map":{"version":3,"sources":[],"mappings":"A"}},
              {"offset":{"line":0,"column":20},"map":{"version":3,"sources":["b.ts"],"mappings":"AAAA"}}]}"#,
        )
        .unwrap();
        assert_eq!(m.lookup(0, 3), Some((0, 0, 2)));
        assert_eq!(m.lookup(0, 9), Some((0, 0, 2)));
        // Without the barrier at column 10 these would borrow a.ts's mapping.
        assert_eq!(m.lookup(0, 12), None);
        assert_eq!(m.lookup(0, 19), None);
        assert_eq!(m.lookup_shifted(0, 12), None);
        assert_eq!(m.lookup(0, 20), Some((1, 0, 0)));
        assert_eq!(m.lookup_shifted(0, 25), Some((1, 0, 5)));

        // The search forward stops at the next section too.
        let m = SourceMap::parse(
            br#"{"version":3,"sections":[
              {"offset":{"line":0,"column":0},"map":{"version":3,"sources":[],"mappings":"A"}},
              {"offset":{"line":0,"column":5},"map":{"version":3,"sources":["a.ts"],"mappings":"AAAA"}}]}"#,
        )
        .unwrap();
        assert_eq!(m.lookup(0, 2), None);
        assert_eq!(m.lookup(0, 5), Some((0, 0, 0)));

        // A flat map keeps the old rule: unmapped code takes the mapping
        // before it on the line.
        let m = SourceMap::parse(br#"{"version":3,"sources":["a.ts"],"mappings":"AAAA,K"}"#);
        assert_eq!(m.unwrap().lookup(0, 7), Some((0, 0, 0)));
    }

    #[test]
    fn mappings_past_the_next_section_are_dropped() {
        // Section 0's second segment (column 10) runs into section 1 (column 8).
        let m = SourceMap::parse(
            br#"{"version":3,"sections":[
              {"offset":{"line":0,"column":0},"map":{"version":3,"sources":["a.ts"],"mappings":"AAAA,UAAU;AACA"}},
              {"offset":{"line":0,"column":8},"map":{"version":3,"sources":["b.ts"],"mappings":"AAAA"}}]}"#,
        )
        .unwrap();
        assert_eq!(
            m.lines,
            [[seg(0, Some((0, 0, 0, None))), seg(8, Some((1, 0, 0, None)))]]
        );
    }

    #[test]
    fn nested_url_and_broken_index_maps() {
        // A nested index map is flattened as well; the offsets add up.
        let m = SourceMap::parse(
            br#"{"version":3,"sections":[{"offset":{"line":1,"column":2},"map":
              {"version":3,"sections":[{"offset":{"line":0,"column":3},"map":
                {"version":3,"sources":["a.ts"],"mappings":"AAAA;AACA"}}]}}]}"#,
        )
        .unwrap();
        assert_eq!(m.lines[1], [seg(5, Some((0, 0, 0, None)))]);
        assert_eq!(m.lines[2], [seg(0, Some((0, 1, 0, None)))]);
        assert_eq!(m.barriers, [(1, 2), (1, 5)]);

        // A source index past the section's own sources stays unmapped: it
        // must not point at the next section's source.
        let m = SourceMap::parse(
            br#"{"version":3,"sections":[
              {"offset":{"line":0,"column":0},"map":{"version":3,"sources":["a.ts"],"mappings":"ACAA"}},
              {"offset":{"line":1,"column":0},"map":{"version":3,"sources":["b.ts"],"mappings":"AAAA"}}]}"#,
        )
        .unwrap();
        assert_eq!(m.lines[0], [seg(0, None)]);

        let empty = SourceMap::parse(br#"{"version":3,"sections":[]}"#).unwrap();
        assert!(empty.sources.is_empty() && empty.lines.is_empty());
        for bad in [
            // A section that points at another file.
            r#"{"version":3,"sections":[{"offset":{"line":0,"column":0},"url":"a.js.map"}]}"#,
            r#"{"version":3,"sections":[{"map":{"version":3,"sources":[],"mappings":""}}]}"#,
            r#"{"version":3,"sections":[{"offset":{"line":-1,"column":0},"map":{"version":3,"sources":[],"mappings":""}}]}"#,
            r#"{"version":3,"sections":{}}"#,
            // Code on line four billion.
            r#"{"version":3,"sections":[{"offset":{"line":4000000000,"column":0},"map":{"version":3,"sources":["a"],"mappings":"AAAA"}}]}"#,
        ] {
            assert!(SourceMap::parse(bad.as_bytes()).is_none(), "{bad}");
        }
        // A far offset with nothing to map costs nothing.
        let far = r#"{"version":3,"sections":[{"offset":{"line":4000000000,"column":0},"map":{"version":3,"sources":[],"mappings":""}}]}"#;
        assert!(SourceMap::parse(far.as_bytes()).unwrap().lines.is_empty());
    }

    fn one_vlq(v: i64) -> String {
        let mut s = String::new();
        vlq_push(&mut s, v);
        s
    }

    /// `mappings` with these VLQ values, one segment.
    fn one_segment(fields: &[i64]) -> String {
        let mut m = String::new();
        for &v in fields {
            vlq_push(&mut m, v);
        }
        format!(r#"{{"version":3,"sources":["a.ts"],"names":["n"],"mappings":"{m}"}}"#)
    }

    #[test]
    fn huge_values_never_panic() {
        // An original column near u32::MAX: shifting past it gives None.
        let m =
            SourceMap::parse(one_segment(&[0, 0, 0, i64::from(u32::MAX) - 1]).as_bytes()).unwrap();
        assert_eq!(m.lookup(0, 0), Some((0, 0, u32::MAX - 1)));
        assert_eq!(m.lookup_shifted(0, 1), Some((0, 0, u32::MAX)));
        assert_eq!(m.lookup_shifted(0, 2), None);
        assert_eq!(m.lookup_shifted(0, u32::MAX), None);
        // Values past u32: that position is unmapped, the map still reads.
        let past = i64::from(u32::MAX) + 5;
        for fields in [
            vec![past, 0, 0, 0],
            vec![0, past, 0, 0],
            vec![0, 0, past, 0],
            vec![0, 0, 0, past],
            vec![0, 0, 0, 0, past],
            vec![0, -1, 0, 0],
        ] {
            let m = SourceMap::parse(one_segment(&fields).as_bytes()).unwrap();
            assert!(m.lookup(0, 0).is_none_or(|p| p == (0, 0, 0)), "{fields:?}");
            assert!(m.lookup_shifted(0, 9).is_none_or(|p| p == (0, 0, 9)));
            let _ = m.rewritten(|l, c| (l, c));
        }
        // Sums of large deltas that would overflow i64, and VLQ runs that
        // are too long: the map is unreadable.
        let big = (1i64 << 53) + 1;
        assert_eq!(vlq_fields(&one_vlq(big)), Some(vec![big]));
        let mut many = String::new();
        for _ in 0..1100 {
            vlq_push(&mut many, big);
            many.push(',');
        }
        let json = format!(r#"{{"version":3,"sources":[],"mappings":"{many}"}}"#);
        assert!(SourceMap::parse(json.as_bytes()).is_none());
        let long = format!(
            r#"{{"version":3,"sources":[],"mappings":"{}A"}}"#,
            "/".repeat(20)
        );
        assert!(SourceMap::parse(long.as_bytes()).is_none());
        assert_eq!(vlq_fields(&"/".repeat(13)), None);
        // An index map whose offset plus a column passes u32: unreadable.
        let wide = r#"{"version":3,"sections":[{"offset":{"line":0,"column":4294967295},"map":{"version":3,"sources":["a"],"mappings":"CAAA"}}]}"#;
        assert!(SourceMap::parse(wide.as_bytes()).is_none());
        // Positions far past the text.
        let starts = line_starts("ab\ncd");
        assert_eq!(byte_at("ab\ncd", &starts, u32::MAX, u32::MAX), None);
        assert_eq!(byte_at("ab\ncd", &starts, 1, u32::MAX), Some(5));
        assert_eq!(position("ab\ncd", &starts, usize::MAX), (1, 2));
    }

    #[test]
    fn ignore_lists_of_flat_maps() {
        let m = SourceMap::parse(
            br#"{"version":3,"sources":["a.js","b.js","c.js"],"mappings":"","ignoreList":[1,7],"x_google_ignoreList":[2]}"#,
        )
        .unwrap();
        assert_eq!(m.ignored, [false, true, true]);
        assert!(m.is_ignored(1) && !m.is_ignored(0) && !m.is_ignored(99));
        assert_eq!(m.sources_content, [None, None, None]);
    }

    /// `(line, UTF-16 column)` of the first `needle` in `js`.
    fn at(js: &str, needle: &str) -> (u32, u32) {
        position(js, &line_starts(js), js.find(needle).expect(needle))
    }

    /// File name and trimmed original line that `needle` in `js` maps to.
    fn origin<'a>(m: &'a SourceMap, js: &str, needle: &str) -> (&'a str, &'a str) {
        let (line, col) = at(js, needle);
        let (src, oline, _) = m.lookup(line, col).expect(needle);
        let content = m.sources_content[src as usize].as_deref().unwrap();
        let name = m.sources[src as usize].rsplit('/').next().unwrap();
        (name, content.lines().nth(oline as usize).unwrap().trim())
    }

    #[test]
    fn real_turbopack_client_chunk() {
        // `next build` (Turbopack, Next.js 16.5.1) with
        // `productionBrowserSourceMaps`: a one-line chunk and an index map with
        // two sections on line 0; the second is one unmapped segment.
        let js = include_str!("../testdata/turbopack-client.js");
        let m = SourceMap::parse(include_bytes!("../testdata/turbopack-client.js.map")).unwrap();
        assert_eq!(
            m.sources,
            [
                "turbopack:///[project]/app/Cart.tsx",
                "turbopack:///[project]/app/Help.tsx"
            ]
        );
        assert_eq!(m.ignored, [false, false]);
        assert_eq!(
            classify_source(&m.sources[0]),
            SourceRef::ProjectRelative("app/Cart.tsx".into())
        );
        assert!(m.sources_content.iter().all(Option::is_some));
        assert_eq!(
            origin(&m, js, "function e(){"),
            ("Help.tsx", "export default function Help() {")
        );
        assert_eq!(
            origin(&m, js, "for(let c=0;c<d.length"),
            (
                "Help.tsx",
                "for (let i = 0; i < TIPS.length && i < limit; i++) {"
            )
        );
        assert_eq!(
            origin(&m, js, "()=>{p(!0)}"),
            ("Cart.tsx", "useEffect(() => {")
        );
        // The chunk's closing `]);` is the second section, which maps nothing.
        let (line, col) = at(js, "],70111)}]);");
        assert!(m.lookup(line, col).is_some());
        assert_eq!(m.lookup(line, col + 9), None);
        assert_eq!(m.lookup_shifted(line, col + 9), None);
    }

    #[test]
    fn real_turbopack_server_chunk() {
        // A `next build` server chunk: ten sections on line 0, some with an
        // empty or a one-field mapping, sources relative to the map, and a
        // generated client-reference proxy in `ignoreList`.
        let js = include_str!("../testdata/turbopack-server.js");
        let m = SourceMap::parse(include_bytes!("../testdata/turbopack-server.js.map")).unwrap();
        assert_eq!(m.sources.len(), 2);
        assert!(m.sources[0].starts_with("../../../../app/Cart.tsx/__nextjs-internal-proxy.mjs"));
        assert_eq!(m.sources[1], "../../../../app/page.tsx");
        assert_eq!(m.ignored, [true, false]);
        assert_eq!(
            classify_source(&m.sources[1]),
            SourceRef::Relative("../../../../app/page.tsx".into())
        );
        assert_eq!(
            origin(&m, js, "function(){let a=new Date"),
            ("page.tsx", "export default function Page() {")
        );
        let (line, col) = at(js, "throw Error");
        assert_eq!(m.lookup(line, col).map(|p| p.0), Some(0));
        // Module wrappers between the sections map to nothing. Without the
        // barriers they would borrow the proxy's last mapping.
        for needle in ["31092,a=>", "var b=a.i(12047)", "93695,", "26030,"] {
            let (line, col) = at(js, needle);
            assert_eq!(m.lookup(line, col), None, "{needle}");
        }
        let (flat, again) = reparsed(&m);
        assert!(flat.get("sections").is_none());
        assert_eq!(flat["ignoreList"], serde_json::json!([0]));
        assert_eq!(again.lines, m.lines);
        assert_eq!(again.sources, m.sources);
    }
}
