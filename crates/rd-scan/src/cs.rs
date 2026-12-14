// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Block extraction for C#.
//!
//! Function-like blocks are methods, constructors, finalizers, operators,
//! property, indexer and event accessors, local functions (all `method` or
//! `function`), and lambdas and anonymous methods (`callback`). Inside them,
//! branch blocks are `if`/`else` bodies, `switch` sections and `catch` clauses,
//! as for JavaScript. Top-level statements are module-level code: they run once
//! at start-up, so they are neutral, but the lambdas they register (minimal API
//! endpoints) are blocks.
//!
//! Each block's [`Counter`] says where `relicdig run` puts the probe call in the
//! instrumented copy of a .NET backend (docs/decisions/0010).

use rd_model::BlockKind;
use tree_sitter::Node;

use crate::{BodyForm, Collector, Counter, Draft, short};

fn named_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

/// Directives whose whole text is neutral.
fn is_directive(kind: &str) -> bool {
    matches!(
        kind,
        "preproc_region"
            | "preproc_endregion"
            | "preproc_pragma"
            | "preproc_nullable"
            | "preproc_define"
            | "preproc_undef"
            | "preproc_warning"
            | "preproc_error"
            | "preproc_line"
            | "ignored_directive"
            | "shebang_directive"
    )
}

/// `#if` / `#elif` / `#else` wrappers, whose children are ordinary code.
fn is_conditional(kind: &str) -> bool {
    kind.starts_with("preproc_if") || kind == "preproc_elif" || kind == "preproc_else"
}

/// First statement inside a `{ ... }` block.
fn first_statement(block: Node<'_>) -> Option<usize> {
    named_children(block)
        .into_iter()
        .find(|c| c.kind() != "comment" && !is_directive(c.kind()))
        .map(|c| c.start_byte())
}

/// Where a declaration's signature starts: after its attributes.
fn signature_start(node: Node<'_>) -> usize {
    children(node)
        .into_iter()
        .find(|c| {
            !matches!(c.kind(), "attribute_list" | "comment") && !c.kind().starts_with("preproc_")
        })
        .map(|c| c.start_byte())
        .unwrap_or_else(|| node.start_byte())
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
    let kind = node.kind();
    match kind {
        "comment" => comments.push((node.start_byte(), node.end_byte())),
        k if is_directive(k) => comments.push((node.start_byte(), node.end_byte())),
        k if is_conditional(k) => conditional(node, col, comments),
        "method_declaration"
        | "constructor_declaration"
        | "destructor_declaration"
        | "operator_declaration"
        | "conversion_operator_declaration"
        | "local_function_statement" => member(node, col, comments),
        "accessor_declaration" => accessor(node, col, comments),
        "property_declaration" | "indexer_declaration" => property(node, col, comments),
        "lambda_expression" | "anonymous_method_expression" => lambda(node, col, comments),
        "if_statement" => if_statement(node, col, comments),
        "switch_body" => switch_body(node, col, comments),
        "catch_clause" => catch_clause(node, col, comments),
        _ => visit_children(node, col, comments),
    }
}

/// `#if`/`#elif`/`#else`/`#endif` lines are neutral; the code between them is not.
fn conditional(node: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    let condition = node.child_by_field_name("condition");
    for child in children(node) {
        if !child.is_named() {
            if child.kind().starts_with('#') {
                let end = match (child.kind(), condition) {
                    ("#if" | "#elif", Some(c)) => c.end_byte(),
                    _ => child.end_byte(),
                };
                comments.push((child.start_byte(), end));
            }
            continue;
        }
        if Some(child) == condition {
            continue;
        }
        visit(child, col, comments);
    }
}

/// Names of the types that enclose `node`, outermost first.
fn owner(node: Node<'_>, col: &Collector<'_>) -> Option<String> {
    let mut names = Vec::new();
    let mut p = node.parent();
    while let Some(n) = p {
        if matches!(
            n.kind(),
            "class_declaration"
                | "struct_declaration"
                | "record_declaration"
                | "record_struct_declaration"
                | "interface_declaration"
        ) {
            if let Some(name) = n.child_by_field_name("name") {
                names.push(col.text(name).to_string());
            }
        }
        p = n.parent();
    }
    if names.is_empty() {
        return None;
    }
    names.reverse();
    Some(names.join("."))
}

/// `(int, string)` from a parameter list: the types only.
fn param_types(list: Option<Node<'_>>, col: &Collector<'_>) -> String {
    let Some(list) = list else {
        return String::new();
    };
    let types: Vec<String> = named_children(list)
        .into_iter()
        .filter(|p| p.kind() == "parameter")
        .map(|p| {
            let ty = p
                .child_by_field_name("type")
                .map(|t| col.text(t))
                .unwrap_or_else(|| col.text(p));
            short(ty, 40)
        })
        .collect();
    types.join(", ")
}

fn has_modifier(node: Node<'_>, col: &Collector<'_>, word: &str) -> bool {
    named_children(node)
        .into_iter()
        .any(|c| c.kind() == "modifier" && col.text(c) == word)
}

/// The `;` that ends an expression-bodied declaration.
fn semicolon_after(node: Node<'_>, after: usize) -> Option<Node<'_>> {
    children(node)
        .into_iter()
        .find(|c| c.kind() == ";" && c.start_byte() >= after)
}

/// Counter for a declaration whose body is `=> expr;`: the arrow becomes the
/// opening of a block body and the `;` its closing.
fn arrow_counter(decl: Node<'_>, arrow: Node<'_>, form: BodyForm) -> Option<(Counter, usize)> {
    let expr = named_children(arrow)
        .into_iter()
        .find(|c| c.kind() != "comment")?;
    let token = children(arrow).into_iter().find(|c| c.kind() == "=>")?;
    let semi = semicolon_after(decl, arrow.end_byte())?;
    let form = if expr.kind() == "throw_expression" {
        BodyForm::Statement
    } else {
        form
    };
    Some((
        Counter::Body {
            head_start: token.start_byte(),
            head_end: token.end_byte(),
            tail_start: semi.start_byte(),
            tail_end: semi.end_byte(),
            form,
        },
        expr.start_byte(),
    ))
}

/// Counter and probe byte for a `{ ... }` body.
fn block_counter(body: Node<'_>) -> (Counter, usize) {
    let open = body.start_byte() + 1;
    (
        Counter::AfterOpen { pos: open },
        first_statement(body).unwrap_or(open),
    )
}

/// Whether `=> expr` of this method, local function or operator yields a value.
fn returns_value(node: Node<'_>, col: &Collector<'_>) -> bool {
    let ty = node
        .child_by_field_name("returns")
        .or_else(|| node.child_by_field_name("type"));
    let Some(ty) = ty else {
        return true;
    };
    let text: String = col.text(ty).split_whitespace().collect();
    if text == "void" {
        return false;
    }
    if has_modifier(node, col, "async") {
        let bare = text.rsplit('.').next().unwrap_or(&text);
        if bare == "Task" || bare == "ValueTask" {
            return false;
        }
    }
    true
}

fn add_function(
    node: Node<'_>,
    kind: BlockKind,
    display: String,
    qual: String,
    counter: Option<(Counter, usize)>,
    col: &mut Collector<'_>,
    comments: &mut Vec<(usize, usize)>,
) {
    let Some((counter, probe)) = counter else {
        visit_children(node, col, comments);
        return;
    };
    let idx = col.add(Draft {
        kind,
        name: display,
        qual_part: qual,
        start_byte: signature_start(node),
        end_byte: node.end_byte(),
        probe,
        counter,
        parent: None,
    });
    col.stack.push(idx);
    visit_children(node, col, comments);
    col.stack.pop();
}

fn member(node: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    let kind = node.kind();
    let params = param_types(node.child_by_field_name("parameters"), col);
    let class = owner(node, col);
    let name = match kind {
        "constructor_declaration"
        | "destructor_declaration"
        | "method_declaration"
        | "local_function_statement" => {
            let n = node
                .child_by_field_name("name")
                .map(|n| col.text(n).to_string())
                .unwrap_or_default();
            let generics = node
                .child_by_field_name("type_parameters")
                .map(|t| col.text(t).to_string())
                .unwrap_or_default();
            match kind {
                "destructor_declaration" => format!("~{n}"),
                "constructor_declaration" if has_modifier(node, col, "static") => {
                    format!("static {n}")
                }
                _ => format!("{n}{generics}"),
            }
        }
        "operator_declaration" => {
            let op = node
                .child_by_field_name("operator")
                .map(|o| col.text(o).to_string())
                .unwrap_or_default();
            format!("operator {op}")
        }
        _ => {
            // conversion operator: `implicit operator decimal`
            let way = children(node)
                .into_iter()
                .find(|c| matches!(c.kind(), "implicit" | "explicit"))
                .map(|c| col.text(c).to_string())
                .unwrap_or_default();
            let ty = node
                .child_by_field_name("type")
                .map(|t| short(col.text(t), 40))
                .unwrap_or_default();
            format!("{way} operator {ty}").trim().to_string()
        }
    };
    let signature = format!("{name}({params})");
    let (block_kind, qual) = if kind == "local_function_statement" {
        (BlockKind::Function, signature)
    } else {
        match &class {
            Some(c) => (BlockKind::Method, format!("{c}.{signature}")),
            None => (BlockKind::Method, signature),
        }
    };
    let counter = match node.child_by_field_name("body") {
        Some(body) if body.kind() == "block" => Some(block_counter(body)),
        Some(arrow) if arrow.kind() == "arrow_expression_clause" => {
            let form = match kind {
                "constructor_declaration" | "destructor_declaration" => BodyForm::Statement,
                _ if returns_value(node, col) => BodyForm::Return,
                _ => BodyForm::Statement,
            };
            arrow_counter(node, arrow, form)
        }
        _ => None,
    };
    add_function(node, block_kind, qual.clone(), qual, counter, col, comments);
}

/// Name of the property, indexer or event that owns an accessor or arrow body.
fn property_name(decl: Node<'_>, col: &Collector<'_>) -> String {
    let base = match decl.kind() {
        "indexer_declaration" => {
            let params = decl
                .child_by_field_name("parameters")
                .map(|list| {
                    named_children(list)
                        .into_iter()
                        .filter(|p| p.kind() == "parameter")
                        .map(|p| {
                            p.child_by_field_name("type")
                                .map(|t| short(col.text(t), 40))
                                .unwrap_or_default()
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            format!("this[{params}]")
        }
        _ => decl
            .child_by_field_name("name")
            .map(|n| col.text(n).to_string())
            .unwrap_or_else(|| "<property>".into()),
    };
    match owner(decl, col) {
        Some(c) => format!("{c}.{base}"),
        None => base,
    }
}

fn property(node: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    match node.child_by_field_name("value") {
        Some(arrow) if arrow.kind() == "arrow_expression_clause" => {
            let name = format!("{}.get", property_name(node, col));
            let counter = arrow_counter(node, arrow, BodyForm::Getter);
            add_function(
                node,
                BlockKind::Method,
                name.clone(),
                name,
                counter,
                col,
                comments,
            );
        }
        _ => visit_children(node, col, comments),
    }
}

fn accessor(node: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    // accessor_declaration → accessor_list → property / indexer / event declaration
    let decl = node.parent().and_then(|l| l.parent());
    let which = node
        .child_by_field_name("name")
        .map(|n| col.text(n).to_string())
        .unwrap_or_default();
    let name = match decl {
        Some(d) => format!("{}.{which}", property_name(d, col)),
        None => which.clone(),
    };
    let counter = match node.child_by_field_name("body") {
        Some(body) if body.kind() == "block" => Some(block_counter(body)),
        Some(arrow) if arrow.kind() == "arrow_expression_clause" => {
            let form = if which == "get" {
                BodyForm::Return
            } else {
                BodyForm::Statement
            };
            arrow_counter(node, arrow, form)
        }
        _ => None,
    };
    add_function(
        node,
        BlockKind::Method,
        name.clone(),
        name,
        counter,
        col,
        comments,
    );
}

fn lambda(node: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    let body = node.child_by_field_name("body").or_else(|| {
        named_children(node)
            .into_iter()
            .find(|c| c.kind() == "block")
    });
    let counter = body.map(|b| {
        if b.kind() == "block" {
            block_counter(b)
        } else {
            let form = if b.kind() == "throw_expression" {
                BodyForm::Statement
            } else {
                BodyForm::Lambda
            };
            (
                Counter::Body {
                    head_start: b.start_byte(),
                    head_end: b.start_byte(),
                    tail_start: b.end_byte(),
                    tail_end: b.end_byte(),
                    form,
                },
                b.start_byte(),
            )
        }
    });
    let name = lambda_name(node, col);
    let Some((counter, probe)) = counter else {
        visit_children(node, col, comments);
        return;
    };
    let idx = col.add(Draft {
        kind: BlockKind::Callback,
        name: name.clone(),
        qual_part: name,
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

fn unquote(node: Node<'_>, col: &Collector<'_>) -> Option<String> {
    match node.kind() {
        "string_literal" | "verbatim_string_literal" | "raw_string_literal" => {
            let text = col.text(node);
            let inner = text.trim_start_matches('@').trim_matches('"');
            Some(short(inner, 30))
        }
        _ => None,
    }
}

/// `app.MapGet`, or `.Select` for long chains.
fn callee_label(callee: Node<'_>, col: &Collector<'_>) -> String {
    let collapsed = short(col.text(callee), 200);
    if collapsed.contains('(') || collapsed.chars().count() > 40 {
        if callee.kind() == "member_access_expression" {
            if let Some(name) = callee.child_by_field_name("name") {
                return format!(".{}", col.text(name));
            }
        }
        return short(&collapsed, 40);
    }
    collapsed
}

fn lambda_name(node: Node<'_>, col: &Collector<'_>) -> String {
    let Some(p) = node.parent() else {
        return "<anonymous> callback".into();
    };
    match p.kind() {
        "argument" => {
            if let Some(n) = p.child_by_field_name("name") {
                return format!("{} callback", col.text(n));
            }
            let Some(list) = p.parent() else {
                return "<anonymous> callback".into();
            };
            let call = list.parent();
            let label = call.and_then(|c| match c.kind() {
                "invocation_expression" => c
                    .child_by_field_name("function")
                    .map(|f| callee_label(f, col)),
                "object_creation_expression" => c
                    .child_by_field_name("type")
                    .map(|t| format!("new {}", short(col.text(t), 40))),
                _ => None,
            });
            let Some(label) = label else {
                return "<anonymous> callback".into();
            };
            let first_string = named_children(list)
                .into_iter()
                .take_while(|a| *a != p)
                .filter(|a| a.kind() == "argument")
                .find_map(|a| named_children(a).into_iter().find_map(|e| unquote(e, col)));
            match first_string {
                Some(s) => format!("{label} '{s}' callback"),
                None => format!("{label} callback"),
            }
        }
        "variable_declarator" => p
            .child_by_field_name("name")
            .map(|n| format!("{}()", col.text(n)))
            .unwrap_or_else(|| "<anonymous> callback".into()),
        "assignment_expression" => {
            let left = p
                .child_by_field_name("left")
                .map(|l| short(col.text(l), 40))
                .unwrap_or_default();
            let op = p
                .child_by_field_name("operator")
                .map(|o| col.text(o))
                .unwrap_or("=");
            if op == "=" {
                format!("{left}()")
            } else {
                format!("{left} {op} callback")
            }
        }
        _ => "<anonymous> callback".into(),
    }
}

fn if_statement(node: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    let cond = node.child_by_field_name("condition");
    let cons = node.child_by_field_name("consequence");
    let alt = node.child_by_field_name("alternative");
    let label = format!(
        "if ({})",
        short(cond.map(|c| col.text(c)).unwrap_or(""), 36)
    );
    for child in named_children(node) {
        if Some(child) == cons {
            branch(child, label.clone(), col, comments);
        } else if Some(child) == alt {
            if child.kind() == "if_statement" {
                visit(child, col, comments);
            } else {
                branch(child, format!("else of {label}"), col, comments);
            }
        } else {
            visit(child, col, comments);
        }
    }
}

fn switch_body(node: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    // tree-sitter gives `case A: case B: stmt` as two sections, the first one empty;
    // C# runs them as one, so their labels are merged.
    let mut pending: Vec<String> = Vec::new();
    for section in named_children(node) {
        if section.kind() != "switch_section" {
            visit(section, col, comments);
            continue;
        }
        // Labels come first, each ending in a `:` that is a direct child; the
        // statements that follow have none of their own.
        let tokens = children(section);
        let colon_end = tokens
            .iter()
            .filter(|c| c.kind() == ":")
            .map(|c| c.end_byte())
            .next_back();
        let label_start = tokens
            .iter()
            .find(|c| matches!(c.kind(), "case" | "default"))
            .map(|c| c.start_byte());
        let Some(colon_end) = colon_end else {
            visit_children(section, col, comments);
            continue;
        };
        let (labels, statements): (Vec<Node<'_>>, Vec<Node<'_>>) = named_children(section)
            .into_iter()
            .partition(|c| c.end_byte() <= colon_end);
        for l in &labels {
            visit(*l, col, comments);
        }
        let from = label_start.unwrap_or(section.start_byte());
        let text = &col.src[from..colon_end.saturating_sub(1).max(from)];
        pending.push(short(std::str::from_utf8(text).unwrap_or(""), 40));
        let first = statements
            .iter()
            .find(|c| c.kind() != "comment" && !is_directive(c.kind()))
            .map(|c| c.start_byte());
        let Some(first) = first else {
            for s in statements {
                visit(s, col, comments);
            }
            continue;
        };
        if !col.in_function() {
            pending.clear();
            for s in statements {
                visit(s, col, comments);
            }
            continue;
        }
        let label = short(&pending.join(", "), 48);
        pending.clear();
        let idx = col.add(Draft {
            kind: BlockKind::Branch,
            name: label.clone(),
            qual_part: label,
            start_byte: colon_end,
            end_byte: section.end_byte().max(colon_end),
            probe: first,
            counter: Counter::AfterOpen { pos: colon_end },
            parent: None,
        });
        col.stack.push(idx);
        for s in statements {
            visit(s, col, comments);
        }
        col.stack.pop();
    }
}

fn catch_clause(node: Node<'_>, col: &mut Collector<'_>, comments: &mut Vec<(usize, usize)>) {
    let body = node.child_by_field_name("body");
    let ty = named_children(node)
        .into_iter()
        .find(|c| c.kind() == "catch_declaration")
        .and_then(|d| d.child_by_field_name("type"))
        .map(|t| short(col.text(t), 36));
    let label = match ty {
        Some(t) => format!("catch ({t})"),
        None => "catch".to_string(),
    };
    for child in named_children(node) {
        if Some(child) == body {
            branch(child, label.clone(), col, comments);
        } else {
            visit(child, col, comments);
        }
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
    let (counter, probe) = if body.kind() == "block" {
        block_counter(body)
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
