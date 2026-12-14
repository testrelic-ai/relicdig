// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Writes the instrumented copy of one C# file: a probe call at the start of
//! every block the scanner found, nothing else changed. No line breaks are
//! added or removed, and the copy starts with `#line 1 "<original path>"`, so
//! the compiler, stack traces and caller info keep the original file and line
//! numbers. Only columns move, and [`Span`]s record where each block ended up
//! so compiler errors can be traced back to the probe that caused them.

use rd_scan::{BodyForm, Counter, ScannedFile};

/// How a block is probed in one build attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// The scanner's form (`return expr;` for a lambda's expression body).
    Full,
    /// A lambda's expression body as a statement (`expr;`): a void lambda.
    Statement,
    /// No probe: the compiler refused both forms (an expression tree, for one).
    Off,
}

impl Level {
    /// The next level down after a compiler error inside this block.
    pub fn demote(self, counter: &Counter, expression_tree: bool) -> Level {
        let lambda = matches!(
            counter,
            Counter::Body {
                form: BodyForm::Lambda,
                ..
            }
        );
        match self {
            Level::Full if lambda && !expression_tree => Level::Statement,
            _ => Level::Off,
        }
    }
}

/// Where one probed block sits in the copy: 1-based lines (the original file's,
/// thanks to `#line`) and 1-based UTF-16 columns (the copy's), as compiler
/// diagnostics report them. `end` is exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub block: usize,
    pub start: (u32, u32),
    pub end: (u32, u32),
}

impl Span {
    pub fn contains(&self, at: (u32, u32)) -> bool {
        self.start <= at && at < self.end
    }

    /// Spans nest, so the smallest one that contains a position is the innermost.
    fn size(&self) -> (u32, u32) {
        (
            self.end.0 - self.start.0,
            if self.end.0 == self.start.0 {
                self.end.1.saturating_sub(self.start.1)
            } else {
                u32::MAX - self.start.1
            },
        )
    }
}

/// The innermost span that contains `at`.
pub fn innermost(spans: &[Span], at: (u32, u32)) -> Option<usize> {
    spans
        .iter()
        .filter(|s| s.contains(at))
        .min_by_key(|s| s.size())
        .map(|s| s.block)
}

#[derive(Debug)]
pub struct Instrumented {
    /// The copy, starting with the `#line` directive.
    pub text: String,
    /// One entry per probed block.
    pub spans: Vec<Span>,
}

struct Edit {
    start: usize,
    end: usize,
    text: String,
    /// 0: closing insert, 1: replacement, 2: opening insert (at equal `start`).
    class: u8,
    /// Inner blocks close first and open last.
    order: i64,
}

/// The `#line` directive for `path`. C# takes the name verbatim, with no
/// escapes, so a path holding `"` cannot be named and the directive is left out.
fn line_directive(path: &str) -> String {
    if path.contains('"') || path.contains('\n') {
        String::new()
    } else {
        format!("#line 1 \"{path}\"\n")
    }
}

pub fn probe_call(file: usize, block: usize) -> String {
    format!("global::RelicDig.Agent.Probe.Hit({file}, {block});")
}

/// Instrument one file. `levels` has one entry per block of `file`.
pub fn instrument(
    text: &str,
    file: &ScannedFile,
    file_idx: usize,
    levels: &[Level],
    original_path: &str,
) -> Instrumented {
    let mut edits: Vec<Edit> = Vec::new();
    let mut probed: Vec<usize> = Vec::new();
    for (i, b) in file.blocks.iter().enumerate() {
        let level = levels.get(i).copied().unwrap_or(Level::Full);
        if level == Level::Off {
            continue;
        }
        let call = probe_call(file_idx, i);
        let open = b.start_byte as i64;
        let before = edits.len();
        match b.counter {
            Counter::AfterOpen { pos } => edits.push(Edit {
                start: pos,
                end: pos,
                text: call,
                class: 2,
                order: open,
            }),
            Counter::Wrap { start, end } => {
                edits.push(Edit {
                    start,
                    end: start,
                    text: format!("{{{call} "),
                    class: 2,
                    order: open,
                });
                edits.push(Edit {
                    start: end,
                    end,
                    text: " }".into(),
                    class: 0,
                    order: -open,
                });
            }
            Counter::Body {
                head_start,
                head_end,
                tail_start,
                tail_end,
                form,
            } => {
                let returns = match form {
                    BodyForm::Return | BodyForm::Getter => true,
                    BodyForm::Statement => false,
                    BodyForm::Lambda => level == Level::Full,
                };
                let ret = if returns { "return " } else { "" };
                let (head, tail) = if form == BodyForm::Getter {
                    (format!("{{ get {{ {call} {ret}"), "; } }".to_string())
                } else {
                    (format!("{{ {call} {ret}"), "; }".to_string())
                };
                edits.push(Edit {
                    start: head_start,
                    end: head_end,
                    text: head,
                    class: if head_start == head_end { 2 } else { 1 },
                    order: open,
                });
                edits.push(Edit {
                    start: tail_start,
                    end: tail_end,
                    text: tail,
                    class: if tail_start == tail_end { 0 } else { 1 },
                    order: -open,
                });
            }
            Counter::Expr { .. } | Counter::None => {}
        }
        if edits.len() > before {
            probed.push(i);
        }
    }
    edits.sort_by(|a, b| {
        a.start
            .cmp(&b.start)
            .then(a.class.cmp(&b.class))
            .then(a.order.cmp(&b.order))
    });

    let mut out = String::with_capacity(text.len() + edits.len() * 48);
    let mut cursor = 0;
    for e in &edits {
        if e.start > cursor {
            out.push_str(&text[cursor..e.start]);
            cursor = e.start;
        }
        out.push_str(&e.text);
        cursor = cursor.max(e.end);
    }
    out.push_str(&text[cursor..]);

    // Where a block's first and last original byte landed: before anything
    // inserted at its start, after anything inserted at its end.
    let delta = |e: &Edit| e.text.len() as i64 - (e.end - e.start) as i64;
    let out_start = |p: usize| -> usize {
        let d: i64 = edits
            .iter()
            .filter(|e| e.end <= p && !(e.start == p && e.end == p))
            .map(delta)
            .sum();
        (p as i64 + d) as usize
    };
    let out_end = |p: usize| -> usize {
        let d: i64 = edits.iter().filter(|e| e.end <= p).map(delta).sum();
        (p as i64 + d) as usize
    };
    let lines = LineIndex::new(&out);
    let spans = probed
        .into_iter()
        .map(|i| {
            let b = &file.blocks[i];
            Span {
                block: i,
                start: lines.position(out_start(b.start_byte)),
                end: lines.position(out_end(b.end_byte)),
            }
        })
        .collect();
    Instrumented {
        text: format!("{}{out}", line_directive(original_path)),
        spans,
    }
}

/// Byte offset → (1-based line, 1-based UTF-16 column).
struct LineIndex<'a> {
    text: &'a str,
    starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    fn new(text: &'a str) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        LineIndex { text, starts }
    }

    fn position(&self, byte: usize) -> (u32, u32) {
        let byte = byte.min(self.text.len());
        let line = match self.starts.binary_search(&byte) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let from = self.starts[line];
        let col: usize = self.text[from..byte].chars().map(char::len_utf16).sum();
        (line as u32 + 1, col as u32 + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_scan::{Lang, scan_source};

    const SRC: &str = r#"public class Cart
{
    public int Count => _items.Count;
    public string Name { get => _name; set => _name = value; }
    public int Add(int qty)
    {
        if (qty <= 0) return 0;
        switch (qty)
        {
            case 1:
                return 1;
        }
        items.ForEach(x => Log(x));
        void Local() => Log(qty);
        return qty;
    }
    void Fail() => throw new System.Exception();
}
app.MapGet("/x", () => "ok");
"#;

    fn levels(f: &ScannedFile, l: Level) -> Vec<Level> {
        vec![l; f.blocks.len()]
    }

    #[test]
    fn probes_every_block_and_keeps_lines() {
        let f = scan_source("api", "Cart.cs", Lang::CSharp, SRC).unwrap();
        let out = instrument(SRC, &f, 3, &levels(&f, Level::Full), "C:/src/Cart.cs");
        insta::assert_snapshot!(out.text);
        assert_eq!(
            out.text.lines().count(),
            SRC.lines().count() + 1,
            "only the #line directive adds a line"
        );
        assert_eq!(out.spans.len(), f.blocks.len());
    }

    #[test]
    fn statement_form_and_off() {
        let f = scan_source("api", "Cart.cs", Lang::CSharp, SRC).unwrap();
        let lambda = f
            .blocks
            .iter()
            .position(|b| b.name == "items.ForEach callback")
            .unwrap();
        let mut lv = levels(&f, Level::Full);
        lv[lambda] = Level::Statement;
        let endpoint = f
            .blocks
            .iter()
            .position(|b| b.name.contains("MapGet"))
            .unwrap();
        lv[endpoint] = Level::Off;
        let out = instrument(SRC, &f, 0, &lv, "Cart.cs");
        assert!(out.text.contains(&format!(
            "x => {{ global::RelicDig.Agent.Probe.Hit(0, {lambda}); Log(x); }}"
        )));
        assert!(out.text.contains("app.MapGet(\"/x\", () => \"ok\");"));
        assert_eq!(out.spans.len(), f.blocks.len() - 1);
    }

    #[test]
    fn errors_map_to_the_innermost_block() {
        let f = scan_source("api", "Cart.cs", Lang::CSharp, SRC).unwrap();
        let out = instrument(SRC, &f, 0, &levels(&f, Level::Full), "Cart.cs");
        let body: Vec<&str> = out.text.lines().skip(1).collect();
        // The `return` that a void lambda cannot have.
        let line = 13;
        let text = body[line - 1];
        let lambda = f
            .blocks
            .iter()
            .position(|b| b.name == "items.ForEach callback")
            .unwrap();
        let col = text.rfind("return").unwrap() as u32 + 1;
        assert_eq!(innermost(&out.spans, (line as u32, col)), Some(lambda));
        // Code of the method itself.
        let add = f
            .blocks
            .iter()
            .position(|b| b.name == "Cart.Add(int)")
            .unwrap();
        assert_eq!(innermost(&out.spans, (15, 9)), Some(add));
        // Outside every block.
        assert_eq!(innermost(&out.spans, (1, 1)), None);
    }

    #[test]
    fn demotion() {
        let lambda = Counter::Body {
            head_start: 0,
            head_end: 0,
            tail_start: 1,
            tail_end: 1,
            form: BodyForm::Lambda,
        };
        assert_eq!(Level::Full.demote(&lambda, false), Level::Statement);
        assert_eq!(Level::Full.demote(&lambda, true), Level::Off);
        assert_eq!(Level::Statement.demote(&lambda, false), Level::Off);
        let method = Counter::AfterOpen { pos: 0 };
        assert_eq!(Level::Full.demote(&method, false), Level::Off);
    }
}
