// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! Human output and the NDJSON event stream.

use std::io::{IsTerminal, Write};

use serde_json::{Value, json};

use crate::cli::{ColorChoice, Global};

#[derive(Debug, Clone)]
pub struct Out {
    pub json: bool,
    pub quiet: bool,
    pub verbose: u8,
    color: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum Style {
    Bold,
    Dim,
    Green,
    Red,
    Yellow,
    Cyan,
}

impl Out {
    pub fn new(g: &Global) -> Out {
        let color = match g.color {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => {
                std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
            }
        };
        Out {
            json: g.json,
            quiet: g.quiet,
            verbose: g.verbose,
            color: color && !g.json,
        }
    }

    pub fn paint(&self, style: Style, text: &str) -> String {
        if !self.color {
            return text.to_string();
        }
        let code = match style {
            Style::Bold => "1",
            Style::Dim => "2",
            Style::Green => "32",
            Style::Red => "31",
            Style::Yellow => "33",
            Style::Cyan => "36",
        };
        format!("\x1b[{code}m{text}\x1b[0m")
    }

    /// One NDJSON event (only with `--json`).
    pub fn event(&self, name: &str, fields: Value) {
        if !self.json {
            return;
        }
        let fields = match fields {
            Value::Object(map) => {
                let mut ordered = serde_json::Map::with_capacity(map.len() + 1);
                ordered.insert("event".into(), json!(name));
                ordered.extend(map);
                Value::Object(ordered)
            }
            other => json!({ "event": name, "data": other }),
        };
        let mut out = std::io::stdout().lock();
        let _ = writeln!(
            out,
            "{}",
            serde_json::to_string(&fields).unwrap_or_default()
        );
        let _ = out.flush();
    }

    /// A numbered stage line, e.g. `[2/5] Scanning`.
    pub fn stage(&self, n: usize, total: usize, text: &str) {
        if self.json || self.quiet {
            return;
        }
        println!(
            "{} {text}",
            self.paint(Style::Cyan, &format!("[{n}/{total}]"))
        );
    }

    /// A normal human line.
    pub fn line(&self, text: &str) {
        if self.json || self.quiet {
            return;
        }
        println!("{text}");
    }

    /// A human line that `-q` keeps (final results).
    pub fn result(&self, text: &str) {
        if self.json {
            return;
        }
        println!("{text}");
    }

    /// Only with `-v`.
    pub fn detail(&self, text: &str) {
        if self.json || self.quiet || self.verbose == 0 {
            return;
        }
        println!("{text}");
    }

    pub fn warn(&self, text: &str) {
        if self.json {
            self.event("warning", json!({ "message": text }));
            return;
        }
        eprintln!("{} {text}", self.paint(Style::Yellow, "warning:"));
    }

    pub fn error(&self, text: &str, code: i32) {
        if self.json {
            self.event("error", json!({ "message": text, "exit_code": code }));
        }
        let mut err = std::io::stderr().lock();
        let _ = writeln!(err, "{} {text}", self.paint(Style::Red, "error:"));
    }
}
