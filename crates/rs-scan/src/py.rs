// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! Block extraction for Python. Python is measured by coverage.py, so blocks
//! carry no counter positions; they name and group lines.

use rs_model::BlockKind;
use tree_sitter::Node;

use crate::{Collector, Counter, Draft, short};

fn named_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

fn first_statement(block: Node<'_>) -> usize {
    named_children(block)
        .into_iter()
        .find(|c| c.kind() != "comment")
        .map(|c| c.start_byte())
        .unwrap_or_else(|| block.start_byte())
}

pub(crate) fn collect(root: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    visit(root, col, comments);
}

fn visit_children(node: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    for child in named_children(node) {
        visit(child, col, comments);
    }
}

/// Name of the class whose body directly holds this definition.
fn enclosing_class(def: Node<'_>, col: &Collector<'_>) -> Option<String> {
    let mut p = def.parent()?;
    if p.kind() == "decorated_definition" {
        p = p.parent()?;
    }
    if p.kind() != "block" {
        return None;
    }
    let class = p.parent()?;
    (class.kind() == "class_definition")
        .then(|| {
            class
                .child_by_field_name("name")
                .map(|n| col.text(n).to_string())
        })
        .flatten()
}

fn visit(node: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    match node.kind() {
        "comment" => comments.push((node.start_byte(), node.end_byte())),
        "function_definition" => {
            let name = node
                .child_by_field_name("name")
                .map(|n| col.text(n).to_string())
                .unwrap_or_default();
            let (kind, display, qual) = match enclosing_class(node, col) {
                Some(class) => (
                    BlockKind::Method,
                    format!("{class}.{name}()"),
                    format!("{class}.{name}"),
                ),
                None => (BlockKind::Function, format!("{name}()"), name),
            };
            let probe = node
                .child_by_field_name("body")
                .map(first_statement)
                .unwrap_or(node.start_byte());
            let idx = col.add(Draft {
                kind,
                name: display,
                qual_part: qual,
                start_byte: node.start_byte(),
                end_byte: node.end_byte(),
                probe,
                counter: Counter::None,
                parent: None,
            });
            col.stack.push(idx);
            visit_children(node, col, comments);
            col.stack.pop();
        }
        "lambda" => {
            let (display, qual) = lambda_name(node, col);
            let probe = node
                .child_by_field_name("body")
                .map(|b| b.start_byte())
                .unwrap_or(node.start_byte());
            let idx = col.add(Draft {
                kind: BlockKind::Callback,
                name: display,
                qual_part: qual,
                start_byte: node.start_byte(),
                end_byte: node.end_byte(),
                probe,
                counter: Counter::None,
                parent: None,
            });
            col.stack.push(idx);
            visit_children(node, col, comments);
            col.stack.pop();
        }
        "if_statement" => {
            let cond = node.child_by_field_name("condition");
            if let Some(c) = cond {
                visit(c, col, comments);
            }
            let label = format!(
                "if ({})",
                short(cond.map(|c| col.text(c)).unwrap_or(""), 36)
            );
            if let Some(cons) = node.child_by_field_name("consequence") {
                branch(cons, label.clone(), col, comments);
            }
            for child in named_children(node) {
                match child.kind() {
                    "elif_clause" => {
                        let c = child.child_by_field_name("condition");
                        if let Some(c) = c {
                            visit(c, col, comments);
                        }
                        let l =
                            format!("elif ({})", short(c.map(|c| col.text(c)).unwrap_or(""), 36));
                        if let Some(cons) = child.child_by_field_name("consequence") {
                            branch(cons, l, col, comments);
                        }
                    }
                    "else_clause" => {
                        if let Some(body) = child.child_by_field_name("body") {
                            branch(body, format!("else of {label}"), col, comments);
                        }
                    }
                    "comment" => comments.push((child.start_byte(), child.end_byte())),
                    _ => {}
                }
            }
        }
        "except_clause" | "except_group_clause" => {
            let mut ty = None;
            let mut body = None;
            for child in named_children(node) {
                match child.kind() {
                    "block" => body = Some(child),
                    "comment" => comments.push((child.start_byte(), child.end_byte())),
                    _ => {
                        if ty.is_none() {
                            ty = Some(child);
                        }
                        visit(child, col, comments);
                    }
                }
            }
            let label = match ty {
                Some(t) => format!("except {}", short(col.text(t), 36)),
                None => "except".to_string(),
            };
            if let Some(b) = body {
                branch(b, label, col, comments);
            }
        }
        "case_clause" => {
            let pattern: Vec<String> = named_children(node)
                .into_iter()
                .filter(|c| c.kind() == "case_pattern")
                .map(|c| col.text(c).to_string())
                .collect();
            let label = format!("case {}", short(&pattern.join(", "), 36));
            match node.child_by_field_name("consequence") {
                Some(cons) => branch(cons, label, col, comments),
                None => visit_children(node, col, comments),
            }
        }
        _ => visit_children(node, col, comments),
    }
}

fn branch(
    body: Node<'_>,
    label: String,
    col: &mut Collector<'_>,
    comments: &mut Vec<(usize, usize)>,
) {
    if !col.in_function() {
        visit(body, col, comments);
        return;
    }
    let idx = col.add(Draft {
        kind: BlockKind::Branch,
        name: label.clone(),
        qual_part: label,
        start_byte: body.start_byte(),
        end_byte: body.end_byte(),
        probe: first_statement(body),
        counter: Counter::None,
        parent: None,
    });
    col.stack.push(idx);
    visit(body, col, comments);
    col.stack.pop();
}

fn lambda_name(node: Node<'_>, col: &Collector<'_>) -> (String, String) {
    if let Some(p) = node.parent() {
        match p.kind() {
            "assignment" if p.child_by_field_name("right") == Some(node) => {
                if let Some(l) = p.child_by_field_name("left") {
                    let n = short(col.text(l), 40);
                    return (format!("{n}()"), n);
                }
            }
            "keyword_argument" => {
                if let Some(k) = p.child_by_field_name("name") {
                    let n = col.text(k).to_string();
                    return (format!("{n}()"), n);
                }
            }
            "argument_list" => {
                if let Some(f) = p.parent().and_then(|c| c.child_by_field_name("function")) {
                    let label = short(col.text(f), 40);
                    let d = format!("{label} callback");
                    return (d.clone(), d);
                }
            }
            _ => {}
        }
    }
    ("<lambda>".into(), "<lambda>".into())
}
