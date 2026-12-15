// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Block extraction for JavaScript, JSX, TypeScript and TSX.

use rd_model::BlockKind;
use tree_sitter::Node;

use crate::{Collector, Counter, Draft, generated, short};

fn named_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

fn is_comment(node: Node<'_>) -> bool {
    matches!(node.kind(), "comment" | "html_comment")
}

/// First statement inside a `{ ... }` block.
fn first_statement(block: Node<'_>) -> Option<usize> {
    named_children(block)
        .into_iter()
        .find(|c| !is_comment(*c))
        .map(|c| c.start_byte())
}

fn strip_parens(s: &str) -> &str {
    let t = s.trim();
    if t.starts_with('(') && t.ends_with(')') && t.len() >= 2 {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

fn unquote(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2 && (t.starts_with(['"', '\'', '`'])) && t.ends_with(&t[..1]) {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

pub(crate) fn collect(root: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    visit(root, col, comments);
}

fn visit_children(node: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    for child in named_children(node) {
        visit(child, col, comments);
    }
}

fn visit(node: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    match node.kind() {
        "comment" | "html_comment" => comments.push((node.start_byte(), node.end_byte())),
        "function_declaration" | "generator_function_declaration" => {
            let name = node
                .child_by_field_name("name")
                .map(|n| col.text(n).to_string());
            let name = name.unwrap_or_else(|| "default".into());
            function_like(
                node,
                BlockKind::Function,
                format!("{name}()"),
                name,
                col,
                comments,
            );
        }
        "method_definition" => {
            let name = node
                .child_by_field_name("name")
                .map(|n| col.text(n).to_string())
                .unwrap_or_else(|| "<method>".into());
            match owner_name(node, col) {
                Some(owner) => function_like(
                    node,
                    BlockKind::Method,
                    format!("{owner}.{name}()"),
                    format!("{owner}.{name}"),
                    col,
                    comments,
                ),
                None => function_like(
                    node,
                    BlockKind::Method,
                    format!("{name}()"),
                    name,
                    col,
                    comments,
                ),
            }
        }
        "arrow_function" if col.generated && generated::is_export_getter(node, col) => {}
        "arrow_function" | "function_expression" | "function" | "generator_function" => {
            let (kind, display, qual) = name_function_expr(node, col);
            function_like(node, kind, display, qual, col, comments);
        }
        "if_statement" => {
            let cond = node.child_by_field_name("condition");
            if let Some(c) = cond {
                visit(c, col, comments);
            }
            let label = format!(
                "if ({})",
                short(strip_parens(cond.map(|c| col.text(c)).unwrap_or("")), 36)
            );
            if let Some(cons) = node.child_by_field_name("consequence") {
                branch(cons, label.clone(), col, comments);
            }
            if let Some(alt) = node.child_by_field_name("alternative") {
                for child in named_children(alt) {
                    if is_comment(child) {
                        comments.push((child.start_byte(), child.end_byte()));
                    } else if child.kind() == "if_statement" {
                        visit(child, col, comments);
                    } else {
                        branch(child, format!("else of {label}"), col, comments);
                    }
                }
            }
        }
        "switch_case" | "switch_default" => {
            let value = node.child_by_field_name("value");
            if let Some(v) = value {
                visit(v, col, comments);
            }
            let colon_end = children(node)
                .into_iter()
                .find(|c| c.kind() == ":")
                .map(|c| c.end_byte());
            let (true, Some(colon_end)) = (col.in_function(), colon_end) else {
                for child in named_children(node) {
                    if Some(child) != value {
                        visit(child, col, comments);
                    }
                }
                return;
            };
            let label = match value {
                Some(v) => format!("case {}", short(col.text(v), 36)),
                None => "default".to_string(),
            };
            let body: Vec<Node<'_>> = named_children(node)
                .into_iter()
                .filter(|c| c.start_byte() >= colon_end)
                .collect();
            let probe = body
                .iter()
                .find(|c| !is_comment(**c))
                .map(|c| c.start_byte())
                .unwrap_or(colon_end);
            let idx = col.add(Draft {
                kind: BlockKind::Branch,
                name: label.clone(),
                qual_part: label,
                start_byte: colon_end,
                end_byte: node.end_byte().max(colon_end),
                probe,
                counter: Counter::AfterOpen { pos: colon_end },
                parent: None,
            });
            col.stack.push(idx);
            for child in body {
                visit(child, col, comments);
            }
            col.stack.pop();
        }
        "catch_clause" => {
            if let Some(p) = node.child_by_field_name("parameter") {
                visit(p, col, comments);
            }
            match node.child_by_field_name("body") {
                Some(body) => branch(body, "catch".into(), col, comments),
                None => visit_children(node, col, comments),
            }
        }
        _ => visit_children(node, col, comments),
    }
}

fn function_like(
    node: Node<'_>,
    kind: BlockKind,
    display: String,
    qual: String,
    col: &mut Collector<'_>,
    comments: &mut Vec<(usize, usize)>,
) {
    let Some(body) = node.child_by_field_name("body") else {
        visit_children(node, col, comments);
        return;
    };
    let (counter, probe) = if body.kind() == "statement_block" {
        let open = body.start_byte() + 1;
        (
            Counter::AfterOpen { pos: open },
            first_statement(body).unwrap_or(open),
        )
    } else {
        (
            Counter::Expr {
                start: body.start_byte(),
                end: body.end_byte(),
            },
            body.start_byte(),
        )
    };
    let idx = col.add(Draft {
        kind,
        name: display,
        qual_part: qual,
        start_byte: node.start_byte(),
        end_byte: node.end_byte(),
        probe,
        counter,
        parent: None,
    });
    col.stack.push(idx);
    visit_children(node, col, comments);
    col.stack.pop();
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
    let (counter, probe) = if body.kind() == "statement_block" {
        let open = body.start_byte() + 1;
        (
            Counter::AfterOpen { pos: open },
            first_statement(body).unwrap_or(open),
        )
    } else {
        (
            Counter::Wrap {
                start: body.start_byte(),
                end: body.end_byte(),
            },
            body.start_byte(),
        )
    };
    let idx = col.add(Draft {
        kind: BlockKind::Branch,
        name: label.clone(),
        qual_part: label,
        start_byte: body.start_byte(),
        end_byte: body.end_byte(),
        probe,
        counter,
        parent: None,
    });
    col.stack.push(idx);
    visit(body, col, comments);
    col.stack.pop();
}

/// Class or object name that owns a method or field.
fn owner_name(member: Node<'_>, col: &Collector<'_>) -> Option<String> {
    let container = member.parent()?;
    match container.kind() {
        "class_body" => {
            let class = container.parent()?;
            if let Some(n) = class.child_by_field_name("name") {
                return Some(col.text(n).to_string());
            }
            binding_name(class, col)
        }
        "object" => binding_name(container, col),
        _ => None,
    }
}

/// Name an expression is bound to: `const x = <expr>`, `obj.x = <expr>`, `{ x: <expr> }`.
fn binding_name(expr: Node<'_>, col: &Collector<'_>) -> Option<String> {
    let p = expr.parent()?;
    match p.kind() {
        "variable_declarator" if p.child_by_field_name("value") == Some(expr) => p
            .child_by_field_name("name")
            .map(|n| col.text(n).to_string()),
        "assignment_expression" if p.child_by_field_name("right") == Some(expr) => {
            let left = p.child_by_field_name("left")?;
            if left.kind() == "member_expression" {
                left.child_by_field_name("property")
                    .map(|n| col.text(n).to_string())
            } else {
                Some(short(col.text(left), 40))
            }
        }
        "pair" if p.child_by_field_name("value") == Some(expr) => p
            .child_by_field_name("key")
            .map(|k| unquote(col.text(k)).to_string()),
        "parenthesized_expression" | "as_expression" | "satisfies_expression" => {
            binding_name(p, col)
        }
        _ => None,
    }
}

/// Name and kind for an arrow function or function expression.
fn name_function_expr(node: Node<'_>, col: &Collector<'_>) -> (BlockKind, String, String) {
    if let Some(name) = col
        .generated
        .then(|| generated::jsx_prop_name(node, col))
        .flatten()
    {
        return (BlockKind::Callback, name.clone(), name);
    }
    if let Some(p) = node.parent() {
        match p.kind() {
            "field_definition" | "public_field_definition" => {
                let field = p
                    .child_by_field_name("property")
                    .or_else(|| p.child_by_field_name("name"))
                    .map(|n| col.text(n).to_string())
                    .unwrap_or_else(|| "<field>".into());
                return match owner_name(p, col) {
                    Some(owner) => (
                        BlockKind::Method,
                        format!("{owner}.{field}()"),
                        format!("{owner}.{field}"),
                    ),
                    None => (BlockKind::Method, format!("{field}()"), field),
                };
            }
            "arguments" => {
                if let Some(call) = p.parent() {
                    let callee = call
                        .child_by_field_name("function")
                        .or_else(|| call.child_by_field_name("constructor"));
                    if let Some(callee) = callee {
                        let label = callee_label(callee, col);
                        let arg = named_children(p)
                            .into_iter()
                            .take_while(|a| *a != node)
                            .find(|a| {
                                a.kind() == "string"
                                    || (a.kind() == "template_string"
                                        && !col.text(*a).contains("${"))
                            })
                            .map(|a| short(unquote(col.text(a)), 30));
                        let display = match arg {
                            Some(a) => format!("{label} '{a}' callback"),
                            None => format!("{label} callback"),
                        };
                        return (BlockKind::Callback, display.clone(), display);
                    }
                }
            }
            "jsx_expression" => {
                if let Some(attr) = p.parent().filter(|a| a.kind() == "jsx_attribute") {
                    if let Some(name) = named_children(attr).into_iter().next() {
                        let n = col.text(name).to_string();
                        return (
                            BlockKind::Callback,
                            format!("{n} callback"),
                            format!("{n} callback"),
                        );
                    }
                }
            }
            "export_statement" => {
                return (BlockKind::Callback, "default()".into(), "default".into());
            }
            _ => {}
        }
        if let Some(name) = binding_name(node, col) {
            return (BlockKind::Callback, format!("{name}()"), name);
        }
    }
    (
        BlockKind::Callback,
        "<anonymous> callback".into(),
        "<anonymous> callback".into(),
    )
}

/// `form.addEventListener`, or `.then` for long chains.
fn callee_label(callee: Node<'_>, col: &Collector<'_>) -> String {
    if let Some(label) = col
        .generated
        .then(|| generated::callee_label(callee, col))
        .flatten()
    {
        return label;
    }
    let collapsed = short(col.text(callee), 200);
    if collapsed.contains('(') || collapsed.chars().count() > 40 {
        if callee.kind() == "member_expression" {
            if let Some(prop) = callee.child_by_field_name("property") {
                return format!(".{}", col.text(prop));
            }
        }
        return short(&collapsed, 40);
    }
    collapsed
}
