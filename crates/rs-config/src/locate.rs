// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! Maps config paths such as `backend[0].entry` to the line they are written on,
//! so every error can name a line.

use std::collections::HashMap;

use serde_saphyr::granit_parser::{Event, Parser};

/// Path -> 1-based line.
#[derive(Debug, Default, Clone)]
pub struct Locator {
    lines: HashMap<String, usize>,
}

/// One path segment.
#[derive(Debug, Clone)]
enum Seg {
    Key(String),
    Index(usize),
}

fn join(segs: &[Seg]) -> String {
    let mut out = String::new();
    for s in segs {
        match s {
            Seg::Key(k) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(k);
            }
            Seg::Index(i) => {
                out.push('[');
                out.push_str(&i.to_string());
                out.push(']');
            }
        }
    }
    out
}

impl Locator {
    pub fn insert(&mut self, path: String, line: usize) {
        self.lines.entry(path).or_insert(line);
    }

    /// The line for `path`, or for its nearest written ancestor.
    pub fn line(&self, path: &str) -> Option<usize> {
        let mut p = path.to_string();
        loop {
            if let Some(l) = self.lines.get(&p) {
                return Some(*l);
            }
            // `backend` may have been written as a single object.
            if let Some(rest) = p.strip_prefix("backend[0]") {
                let alt = format!("backend{rest}");
                if let Some(l) = self.lines.get(&alt) {
                    return Some(*l);
                }
            }
            p = parent(&p)?;
        }
    }

    /// Build a locator for YAML text.
    pub fn yaml(text: &str) -> Locator {
        enum Frame {
            Map {
                key: Option<String>,
                expect_key: bool,
            },
            Seq {
                idx: usize,
            },
        }
        fn path_of(stack: &[Frame]) -> Vec<Seg> {
            stack
                .iter()
                .filter_map(|f| match f {
                    Frame::Map { key: Some(k), .. } => Some(Seg::Key(k.clone())),
                    Frame::Map { key: None, .. } => None,
                    Frame::Seq { idx } => Some(Seg::Index(*idx)),
                })
                .collect()
        }
        fn after_value(stack: &mut [Frame]) {
            match stack.last_mut() {
                Some(Frame::Map { expect_key, .. }) => *expect_key = true,
                Some(Frame::Seq { idx }) => *idx += 1,
                None => {}
            }
        }

        let mut loc = Locator::default();
        let mut stack: Vec<Frame> = Vec::new();
        let mut parser = Parser::new_from_str(text);
        while let Some(Ok((event, span))) = parser.next_event() {
            let line = span.start.line();
            match event {
                Event::MappingStart { .. } | Event::SequenceStart { .. } => {
                    if let Some(Frame::Seq { .. }) = stack.last() {
                        loc.insert(join(&path_of(&stack)), line);
                    }
                    if matches!(event, Event::MappingStart { .. }) {
                        stack.push(Frame::Map {
                            key: None,
                            expect_key: true,
                        });
                    } else {
                        stack.push(Frame::Seq { idx: 0 });
                    }
                }
                Event::MappingEnd { .. } | Event::SequenceEnd { .. } => {
                    stack.pop();
                    after_value(&mut stack);
                }
                Event::Scalar { value, .. } => {
                    let is_key = matches!(
                        stack.last(),
                        Some(Frame::Map {
                            expect_key: true,
                            ..
                        })
                    );
                    if is_key {
                        if let Some(Frame::Map { key, expect_key }) = stack.last_mut() {
                            *key = Some(value.to_string());
                            *expect_key = false;
                        }
                        loc.insert(join(&path_of(&stack)), line);
                    } else {
                        if let Some(Frame::Seq { .. }) = stack.last() {
                            loc.insert(join(&path_of(&stack)), line);
                        }
                        after_value(&mut stack);
                    }
                }
                Event::Alias { .. } => after_value(&mut stack),
                _ => {}
            }
        }
        loc
    }

    /// Build a locator for JSON text.
    pub fn json(text: &str) -> Locator {
        enum Frame {
            Obj {
                key: Option<String>,
                expect_key: bool,
            },
            Arr {
                idx: usize,
            },
        }
        fn path_of(stack: &[Frame]) -> Vec<Seg> {
            stack
                .iter()
                .filter_map(|f| match f {
                    Frame::Obj { key: Some(k), .. } => Some(Seg::Key(k.clone())),
                    Frame::Obj { key: None, .. } => None,
                    Frame::Arr { idx } => Some(Seg::Index(*idx)),
                })
                .collect()
        }
        let mut loc = Locator::default();
        let mut stack: Vec<Frame> = Vec::new();
        let mut line = 1usize;
        let mut chars = text.chars().peekable();
        let mut value_started = false; // a scalar value in an array was already recorded
        while let Some(c) = chars.next() {
            match c {
                '\n' => line += 1,
                '{' | '[' => {
                    if let Some(Frame::Arr { .. }) = stack.last() {
                        loc.insert(join(&path_of(&stack)), line);
                    }
                    stack.push(if c == '{' {
                        Frame::Obj {
                            key: None,
                            expect_key: true,
                        }
                    } else {
                        Frame::Arr { idx: 0 }
                    });
                    value_started = false;
                }
                '}' | ']' => {
                    stack.pop();
                    value_started = true;
                }
                ',' => {
                    match stack.last_mut() {
                        Some(Frame::Obj { expect_key, .. }) => *expect_key = true,
                        Some(Frame::Arr { idx }) => *idx += 1,
                        None => {}
                    }
                    value_started = false;
                }
                '"' => {
                    let mut s = String::new();
                    while let Some(ch) = chars.next() {
                        match ch {
                            '\\' => {
                                if let Some(esc) = chars.next() {
                                    s.push(esc);
                                }
                            }
                            '"' => break,
                            '\n' => {
                                line += 1;
                                s.push(ch);
                            }
                            _ => s.push(ch),
                        }
                    }
                    let is_key = matches!(
                        stack.last(),
                        Some(Frame::Obj {
                            expect_key: true,
                            ..
                        })
                    );
                    if is_key {
                        if let Some(Frame::Obj { key, expect_key }) = stack.last_mut() {
                            *key = Some(s);
                            *expect_key = false;
                        }
                        loc.insert(join(&path_of(&stack)), line);
                    } else if let Some(Frame::Arr { .. }) = stack.last() {
                        if !value_started {
                            loc.insert(join(&path_of(&stack)), line);
                            value_started = true;
                        }
                    }
                }
                c if c.is_whitespace() || c == ':' => {}
                _ => {
                    if let Some(Frame::Arr { .. }) = stack.last() {
                        if !value_started {
                            loc.insert(join(&path_of(&stack)), line);
                            value_started = true;
                        }
                    }
                }
            }
        }
        loc
    }
}

/// `a.b[2].c` -> `a.b[2]` -> `a.b` -> `a`.
fn parent(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let cut = path.rfind(['.', '['])?;
    Some(path[..cut].to_string())
}

/// Convert TXT key syntax (`backend.0.runtime`) to locator syntax (`backend[0].runtime`).
pub fn txt_path(key: &str) -> String {
    let segs: Vec<Seg> = key
        .split('.')
        .map(|s| match s.parse::<usize>() {
            Ok(i) => Seg::Index(i),
            Err(_) => Seg::Key(s.to_string()),
        })
        .collect();
    join(&segs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_paths() {
        let text = "version: 1\nfrontend:\n  root: src\nbackend:\n  - name: api\n    runtime: node\n    routes: [/api, /auth]\n";
        let loc = Locator::yaml(text);
        assert_eq!(loc.line("version"), Some(1));
        assert_eq!(loc.line("frontend.root"), Some(3));
        assert_eq!(loc.line("backend[0].runtime"), Some(6));
        assert_eq!(loc.line("backend[0].routes[1]"), Some(7));
        assert_eq!(loc.line("backend[0].missing"), Some(5));
    }

    #[test]
    fn yaml_single_backend_object() {
        let text = "backend:\n  root: src\n  runtime: node\n";
        let loc = Locator::yaml(text);
        assert_eq!(loc.line("backend[0].runtime"), Some(3));
    }

    #[test]
    fn json_paths() {
        let text = "{\n  \"version\": 1,\n  \"backend\": [\n    { \"root\": \"src\",\n      \"routes\": [\"/api\", \"/x\"] }\n  ]\n}\n";
        let loc = Locator::json(text);
        assert_eq!(loc.line("version"), Some(2));
        assert_eq!(loc.line("backend[0].root"), Some(4));
        assert_eq!(loc.line("backend[0].routes"), Some(5));
    }

    #[test]
    fn txt_path_indices() {
        assert_eq!(txt_path("backend.0.runtime"), "backend[0].runtime");
        assert_eq!(txt_path("frontend.root"), "frontend.root");
    }
}
