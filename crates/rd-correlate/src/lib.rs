// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Turns raw signals into one answer per test: for each source file, which
//! blocks ran and which lines were hit, missed or neutral.
//!
//! Line status:
//! - **neutral** (never counted): blank, comment and closing-only lines, and
//!   module-level code, which runs once at start-up rather than per test;
//! - **hit**: the line's first code byte ran in this test (a function's header
//!   line is hit exactly when the function is);
//! - **miss**: the line is inside a function or branch that did not run.

pub mod remap;

use std::collections::HashSet;

use rd_collect::V8Function;
use rd_model::FileCoverage;
use rd_scan::ScannedFile;

pub use remap::Remap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorrelateError {
    /// The script V8 ran differs from the file the scanner read.
    SourceMismatch { path: String },
}

impl std::error::Error for CorrelateError {}

impl std::fmt::Display for CorrelateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CorrelateError::SourceMismatch { path } => {
                write!(
                    f,
                    "{path}: the code the backend ran differs from the file on disk"
                )
            }
        }
    }
}

/// Byte offset for every UTF-16 code unit offset (length = UTF-16 length + 1).
/// V8 coverage offsets count UTF-16 code units, so non-ASCII source would
/// shift every range without this table.
pub fn utf16_to_byte(text: &str) -> Vec<u32> {
    let mut table = Vec::with_capacity(text.len() + 1);
    for (byte, ch) in text.char_indices() {
        for _ in 0..ch.len_utf16() {
            table.push(byte as u32);
        }
    }
    table.push(text.len() as u32);
    table
}

const UNPAINTED: u8 = 0;
const TOP_LEVEL: u8 = 1;
const FUNCTION: u8 = 2;

/// Per-byte painting of V8 ranges.
pub struct Painting {
    count: Vec<u64>,
    kind: Vec<u8>,
}

impl Painting {
    /// Paint ranges sorted by start ascending, end descending, so inner ranges
    /// override outer ones. Ranges of the top-level (module) function are
    /// marked so they read as neutral.
    pub fn new(text: &str, functions: &[V8Function]) -> Painting {
        let table = utf16_to_byte(text);
        let utf16_len = (table.len() - 1) as u32;
        let to_byte = |off: u32| table[(off.min(utf16_len)) as usize] as usize;
        let mut ranges: Vec<(usize, usize, u64, u8)> = Vec::new();
        for f in functions {
            let Some(first) = f.ranges.first() else {
                continue;
            };
            let top = first.start_offset == 0 && first.end_offset >= utf16_len;
            let kind = if top { TOP_LEVEL } else { FUNCTION };
            for r in &f.ranges {
                ranges.push((
                    to_byte(r.start_offset),
                    to_byte(r.end_offset),
                    r.count,
                    kind,
                ));
            }
        }
        ranges.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        let mut count = vec![0u64; text.len() + 1];
        let mut kind = vec![UNPAINTED; text.len() + 1];
        for (s, e, c, k) in ranges {
            let e = e.min(text.len());
            for i in s..e {
                count[i] = c;
                kind[i] = k;
            }
        }
        Painting { count, kind }
    }

    /// Executed: painted by a non-top-level range with a count above zero.
    pub fn hit(&self, byte: usize) -> bool {
        self.kind.get(byte) == Some(&FUNCTION) && self.count.get(byte).is_some_and(|c| *c > 0)
    }
}

fn finish(
    file: &ScannedFile,
    block_hit: &[bool],
    line_hit: impl Fn(usize) -> bool,
) -> FileCoverage {
    let mut cov = FileCoverage {
        blocks: file
            .blocks
            .iter()
            .zip(block_hit)
            .filter(|(_, h)| **h)
            .map(|(b, _)| b.id.clone())
            .collect(),
        ..Default::default()
    };
    for (i, info) in file.lines.iter().enumerate() {
        let (Some(_), Some(_)) = (info.owner, info.first_code) else {
            continue;
        };
        let hit = match info.header_of {
            Some(h) => block_hit[h],
            None => line_hit(i),
        };
        if hit {
            cov.lines_hit.push(i as u32 + 1);
        } else {
            cov.lines_miss.push(i as u32 + 1);
        }
    }
    cov
}

/// Backend file measured by V8. `script_source` is the text V8 compiled: the
/// file itself, or a transpiled version of it (TypeScript through `tsx` and
/// similar loaders) that carries an inline source map back to the file.
pub fn correlate_v8(
    file: &ScannedFile,
    disk_text: &str,
    script_source: &str,
    functions: &[V8Function],
) -> Result<FileCoverage, CorrelateError> {
    let paint = Painting::new(script_source, functions);
    if disk_text == script_source {
        let block_hit: Vec<bool> = file.blocks.iter().map(|b| paint.hit(b.probe)).collect();
        return Ok(finish(file, &block_hit, |i| {
            file.lines[i].first_code.is_some_and(|fc| paint.hit(fc))
        }));
    }
    let remap = Remap::new(script_source, disk_text, &file.path).map_err(|_| {
        CorrelateError::SourceMismatch {
            path: file.path.clone(),
        }
    })?;
    let hit = |orig: usize| remap.to_generated(orig).is_some_and(|g| paint.hit(g));
    let block_hit: Vec<bool> = file.blocks.iter().map(|b| hit(b.probe)).collect();
    Ok(finish(file, &block_hit, |i| {
        file.lines[i].first_code.is_some_and(hit)
    }))
}

/// A backend file that no V8 script matched in this test: nothing in it ran.
pub fn nothing_ran(file: &ScannedFile) -> FileCoverage {
    let block_hit = vec![false; file.blocks.len()];
    finish(file, &block_hit, |_| false)
}

/// Frontend file: block hits arrive directly; a line takes its owning block's status.
pub fn correlate_frontend(file: &ScannedFile, hits: &HashSet<&str>) -> FileCoverage {
    correlate_blocks(file, hits)
}

/// A file measured by block (the frontend, and .NET backends through their
/// probe): a line takes its owning block's status.
pub fn correlate_blocks(file: &ScannedFile, hits: &HashSet<&str>) -> FileCoverage {
    let block_hit: Vec<bool> = file
        .blocks
        .iter()
        .map(|b| hits.contains(b.id.as_str()))
        .collect();
    finish(file, &block_hit, |i| {
        file.lines[i].owner.is_some_and(|o| block_hit[o])
    })
}

/// For each block, whether its first statement sits on its header line (a
/// one-line function, or a lambda). A byte's line is the last line whose
/// first code byte is at or before it.
fn one_line_blocks(file: &ScannedFile) -> Vec<bool> {
    let starts: Vec<(usize, usize)> = file
        .lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| l.first_code.map(|fc| (fc, i)))
        .collect();
    file.blocks
        .iter()
        .map(|b| {
            let k = starts.partition_point(|(fc, _)| *fc <= b.probe);
            let probe_line = k.checked_sub(1).map(|k| starts[k].1);
            probe_line.is_some() && probe_line == (b.start_line as usize).checked_sub(1)
        })
        .collect()
}

/// Backend file measured by line (Python, coverage.py). `executed` are the
/// lines that ran since the reset, `executable` the file's statements
/// (docs/decisions/0012).
///
/// - A block is hit when an executed line falls inside its body and outside
///   its nested blocks. A `def` line runs when the definition does, not when
///   the function is called, so an executed header line counts for the
///   enclosing block; only a one-line function or lambda, whose body shares
///   the header line, counts as run itself.
/// - Lines: header lines follow their block (decision 0003); executed lines
///   are hit; executable lines that did not run are missed; module-level
///   lines are neutral. A code line coverage.py does not report (`else:`,
///   `finally:`, a docstring, a statement's continuation line) takes the
///   status of the next reported line of the same block, else the previous
///   one, else the block's.
pub fn correlate_lines(file: &ScannedFile, executed: &[u32], executable: &[u32]) -> FileCoverage {
    correlate_python(file, executed, executable, None)
}

/// Live Python agents provide instruction positions. None preserves the
/// line-only interpretation of recordings from older agents.
pub fn correlate_python(
    file: &ScannedFile,
    executed: &[u32],
    executable: &[u32],
    positions: Option<&[usize]>,
) -> FileCoverage {
    let executed: HashSet<u32> = executed.iter().copied().collect();
    let executable: HashSet<u32> = executable.iter().copied().collect();
    let ran = |i: usize| executed.contains(&(i as u32 + 1));
    let one_line = one_line_blocks(file);
    let mut block_hit = vec![false; file.blocks.len()];
    if let Some(points) = positions {
        // A function's definition and a lambda's construction precede the
        // body probe. An inline branch starts at the suite, after its test.
        // Select only the innermost body so calling a stored lambda after
        // reset never credits its factory.
        for &point in points {
            if let Some((index, _)) = file
                .blocks
                .iter()
                .enumerate()
                .filter(|(_, b)| b.probe <= point && point < b.end_byte)
                .max_by_key(|(_, b)| b.start_byte)
            {
                block_hit[index] = true;
            }
        }
    }
    for (i, info) in file.lines.iter().enumerate() {
        if !ran(i) || info.first_code.is_none() {
            continue;
        }
        match (info.header_of, info.owner) {
            (Some(h), _) if one_line[h] => {
                if positions.is_none() {
                    block_hit[h] = true;
                }
            }
            (Some(h), _) => {
                if let Some(p) = file.blocks[h].parent {
                    block_hit[p] = true;
                }
            }
            (None, Some(o)) => block_hit[o] = true,
            (None, None) => {}
        }
    }

    // Status of every line coverage.py reported, and of header lines.
    let mut status: Vec<Option<bool>> = file
        .lines
        .iter()
        .enumerate()
        .map(|(i, info)| match info.header_of {
            Some(h) => Some(block_hit[h]),
            None if ran(i) => Some(true),
            None if executable.contains(&(i as u32 + 1)) => Some(false),
            None => None,
        })
        .collect();
    // The other code lines, per owning block: next reported line, else previous.
    let mut by_owner: Vec<Vec<usize>> = vec![Vec::new(); file.blocks.len()];
    for (i, info) in file.lines.iter().enumerate() {
        if let (Some(o), Some(_)) = (info.owner, info.first_code) {
            by_owner[o].push(i);
        }
    }
    for (o, lines) in by_owner.iter().enumerate() {
        for (k, &i) in lines.iter().enumerate() {
            if status[i].is_some() {
                continue;
            }
            let next = lines[k + 1..].iter().find_map(|&j| status[j]);
            let prev = lines[..k].iter().rev().find_map(|&j| status[j]);
            status[i] = Some(next.or(prev).unwrap_or(block_hit[o]));
        }
    }
    finish(file, &block_hit, |i| status[i].unwrap_or(false))
}

#[cfg(test)]
mod tests;
