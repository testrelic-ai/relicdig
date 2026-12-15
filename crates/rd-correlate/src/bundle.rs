// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Bundled scripts: one script V8 ran holds code of several files (a Next.js
//! server chunk, a webpack `eval` module), and one file can be in several
//! scripts (Next.js builds Server Components and server-side rendering in
//! separate layers). The script's source map, an index map flattened by
//! rd-srcmap, says where each file's code went.
//!
//! [`MapRemap`] turns a byte of the file on disk into every byte of the
//! script that came from it; a block ran when any of them ran. Coverage of
//! one file from several scripts is the union ([`merge`]).

use rd_model::FileCoverage;
use rd_scan::ScannedFile;
use rd_srcmap::SourceMap;

use crate::remap::RemapError;
use crate::{Painting, finish};

/// File bytes to script bytes, from one script's map.
#[derive(Debug, Clone)]
pub struct MapRemap {
    /// `(original line, original byte, script byte)`, sorted.
    pairs: Vec<(u32, usize, usize)>,
    /// Byte offset where each line of the file starts.
    line_starts: Vec<usize>,
}

/// Same text, ignoring a byte order mark and CRLF line ends.
fn same_text(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    norm(a) == norm(b)
}

/// Byte offsets of UTF-16 columns on one line, for columns that only grow.
struct Columns<'a> {
    chars: std::str::CharIndices<'a>,
    start: usize,
    end: usize,
    units: u32,
    /// Byte of the next character, and its UTF-16 column.
    at: (usize, u32),
}

impl<'a> Columns<'a> {
    fn new(text: &'a str, start: usize, end: usize) -> Columns<'a> {
        Columns {
            chars: text[start..end].char_indices(),
            start,
            end,
            units: 0,
            at: (start, 0),
        }
    }

    /// The byte where `col` starts (the line's end when past it).
    fn byte(&mut self, col: u32) -> usize {
        while self.at.1 < col {
            match self.chars.next() {
                Some((i, ch)) => {
                    self.units += ch.len_utf16() as u32;
                    // `at` is the byte after `ch`.
                    self.at = (self.start + i + ch.len_utf8(), self.units);
                }
                None => return self.end,
            }
        }
        self.at.0
    }
}

impl MapRemap {
    /// From the script V8 ran, its map, the map's source indexes that are
    /// this file, and the file on disk. When the map holds the file's text
    /// (`sourcesContent`) and it is not the text on disk, the script was
    /// built from another version of the file: [`RemapError::OtherSource`].
    pub fn new(
        script: &str,
        map: &SourceMap,
        sources: &[usize],
        disk: &str,
    ) -> Result<MapRemap, RemapError> {
        for &i in sources {
            if let Some(Some(content)) = map.sources_content.get(i) {
                if !same_text(content, disk) {
                    return Err(RemapError::OtherSource);
                }
            }
        }
        let wanted = |src: u32| sources.contains(&(src as usize));
        let gen_starts = rd_srcmap::line_starts(script);
        let disk_starts = rd_srcmap::line_starts(disk);
        let mut pairs = Vec::new();
        for (line, segs) in map.lines.iter().enumerate() {
            if !segs.iter().any(|s| s.orig.is_some_and(|o| wanted(o.0))) {
                continue;
            }
            let Some(&start) = gen_starts.get(line) else {
                break;
            };
            let end = gen_starts
                .get(line + 1)
                .map(|e| e - 1)
                .unwrap_or(script.len());
            let mut cols = Columns::new(script, start, end);
            for s in segs {
                let Some((src, oline, ocol, _)) = s.orig else {
                    continue;
                };
                if !wanted(src) {
                    continue;
                }
                let g = cols.byte(s.gen_col);
                if let Some(o) = rd_srcmap::byte_at(disk, &disk_starts, oline, ocol) {
                    pairs.push((oline, o, g));
                }
            }
        }
        if pairs.is_empty() {
            return Err(RemapError::Invalid);
        }
        // (line, byte) order is byte order.
        pairs.sort_unstable();
        pairs.dedup();
        Ok(MapRemap {
            pairs,
            line_starts: disk_starts,
        })
    }

    /// True when some code of 0-based `line` of the file is in the script.
    pub fn maps_line(&self, line: u32) -> bool {
        let i = self.pairs.partition_point(|p| p.0 < line);
        self.pairs.get(i).is_some_and(|p| p.0 == line)
    }

    /// Every script byte the code at `orig` (a byte of the file) went to:
    /// from the nearest mapped byte at or before it on its line, moved on by
    /// the distance, or else the first mapped byte after it on that line.
    pub fn to_generated(&self, orig: usize) -> Vec<usize> {
        let line = match self.line_starts.binary_search(&orig) {
            Ok(l) => l,
            Err(l) => l - 1,
        } as u32;
        let i = self.pairs.partition_point(|p| p.1 <= orig);
        if let Some(&(l, o, _)) = i.checked_sub(1).map(|k| &self.pairs[k]) {
            if l == line {
                let first = self.pairs[..i].partition_point(|p| p.1 < o);
                return self.pairs[first..i]
                    .iter()
                    .map(|(_, _, g)| g + (orig - o))
                    .collect();
            }
        }
        match self.pairs.get(i) {
            Some(&(l, o, _)) if l == line => self.pairs[i..]
                .iter()
                .take_while(|p| p.1 == o)
                .map(|(_, _, g)| *g)
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// Coverage of `file` from one bundled script, painted once for all its files.
/// A line the map says nothing about (a JSX closing tag, a type the compiler
/// dropped) takes the status of the block it belongs to.
pub fn correlate_mapped(file: &ScannedFile, paint: &Painting, remap: &MapRemap) -> FileCoverage {
    let hit = |orig: usize| remap.to_generated(orig).into_iter().any(|g| paint.hit(g));
    let block_hit: Vec<bool> = file.blocks.iter().map(|b| hit(b.probe)).collect();
    finish(file, &block_hit, |i| {
        if remap.maps_line(i as u32) {
            file.lines[i].first_code.is_some_and(hit)
        } else {
            file.lines[i].owner.is_some_and(|o| block_hit[o])
        }
    })
}

/// Add `more` to `into`: a block or line that ran in either ran. Blocks keep
/// the order they were first seen in; lines stay sorted.
pub fn merge(into: &mut FileCoverage, more: FileCoverage) {
    for b in more.blocks {
        if !into.blocks.contains(&b) {
            into.blocks.push(b);
        }
    }
    let mut hit: std::collections::BTreeSet<u32> = into.lines_hit.iter().copied().collect();
    hit.extend(more.lines_hit);
    let mut miss: std::collections::BTreeSet<u32> = into.lines_miss.iter().copied().collect();
    miss.extend(more.lines_miss);
    into.lines_miss = miss.difference(&hit).copied().collect();
    into.lines_hit = hit.into_iter().collect();
}
