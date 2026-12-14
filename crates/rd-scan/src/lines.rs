// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Per-line facts used by the correlator: the line's first code byte, the
//! block that owns it, and whether it is a function's header line.

use serde::{Deserialize, Serialize};

use crate::{Lang, ScanBlock};

/// Facts about one line.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineInfo {
    /// First byte that is code: not whitespace, not inside a comment, and not
    /// a closing character (`} ] ) ; ,`, and `{` in C#). `None` for blank, comment-only and
    /// closing-only lines, which are always neutral.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_code: Option<usize>,
    /// Innermost block containing `first_code`, or the block whose header
    /// starts on this line. `None` means module-level code (neutral).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<usize>,
    /// Set when a function, method or callback starts on this line: the line
    /// is hit exactly when that block is hit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_of: Option<usize>,
}

/// Byte offset where each line starts.
pub fn line_starts(src: &[u8]) -> Vec<usize> {
    let mut v = vec![0];
    for (i, b) in src.iter().enumerate() {
        if *b == b'\n' {
            v.push(i + 1);
        }
    }
    v
}

/// Characters that never start a line's code. In C#, braces usually sit on a
/// line of their own (`{` after a signature, an `if` or an initializer), so an
/// opening brace is skipped too; a line such as `{ return x; }` still counts
/// from `return`.
fn is_closing(b: u8, lang: Lang) -> bool {
    matches!(b, b'}' | b']' | b')' | b';' | b',') || (b == b'{' && lang == Lang::CSharp)
}

/// End of the comment containing `pos`, if any. `comments` is sorted.
fn comment_end(comments: &[(usize, usize)], pos: usize) -> Option<usize> {
    let idx = comments.partition_point(|(s, _)| *s <= pos);
    if idx == 0 {
        return None;
    }
    let (s, e) = comments[idx - 1];
    (s <= pos && pos < e).then_some(e)
}

pub fn analyze(
    src: &[u8],
    starts: &[usize],
    blocks: &[ScanBlock],
    comments: &[(usize, usize)],
    lang: Lang,
) -> Vec<LineInfo> {
    let mut out = Vec::with_capacity(starts.len());
    // Function-like blocks by start line, for the header rule.
    let mut headers: Vec<(u32, usize)> = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.kind.is_function_like())
        .map(|(i, b)| (b.start_line, i))
        .collect();
    headers.sort_unstable();

    for (li, &ls) in starts.iter().enumerate() {
        let le = starts.get(li + 1).copied().unwrap_or(src.len());
        let mut first = None;
        let mut p = ls;
        while p < le {
            let b = src[p];
            if b == b'\n' || b == b'\r' || b == b' ' || b == b'\t' || b == 0x0c {
                p += 1;
                continue;
            }
            if let Some(end) = comment_end(comments, p) {
                p = end;
                continue;
            }
            if is_closing(b, lang) {
                p += 1;
                continue;
            }
            first = Some(p);
            break;
        }
        let line_no = li as u32 + 1;
        let mut info = LineInfo {
            first_code: first,
            ..Default::default()
        };
        if let Some(fc) = first {
            // Header rule: innermost function-like block starting on this line.
            let lo = headers.partition_point(|(l, _)| *l < line_no);
            let hi = headers.partition_point(|(l, _)| *l <= line_no);
            let header = headers[lo..hi]
                .iter()
                .map(|(_, i)| *i)
                .max_by_key(|&i| blocks[i].start_byte);
            if let Some(h) = header {
                info.header_of = Some(h);
                info.owner = Some(h);
            } else {
                info.owner = innermost(blocks, fc);
            }
        }
        out.push(info);
    }
    // `line_starts` adds an entry after a trailing newline; drop that empty line.
    if src.last() == Some(&b'\n') {
        out.pop();
    }
    out
}

/// Innermost block containing byte `pos`.
fn innermost(blocks: &[ScanBlock], pos: usize) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, b) in blocks.iter().enumerate() {
        if b.start_byte <= pos && pos < b.end_byte {
            best = match best {
                Some(j) if blocks[j].start_byte > b.start_byte => Some(j),
                Some(j)
                    if blocks[j].start_byte == b.start_byte && blocks[j].end_byte <= b.end_byte =>
                {
                    Some(j)
                }
                _ => Some(i),
            };
        }
    }
    best
}
