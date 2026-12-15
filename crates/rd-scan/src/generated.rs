// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Rules for scanning served (bundled) JavaScript, used only by the gateway
//! through [`crate::scan_generated`]: bundler helper code is not a block, and
//! bundler call shapes get the names the original code has, so name matching
//! finds the original block IDs. Scans of original files never use them.

use std::ops::Range;

use tree_sitter::Node;

use crate::Collector;

fn named(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|c| !matches!(c.kind(), "comment" | "html_comment"))
        .collect()
}

/// `(x)` → `x`, through any number of parentheses.
fn unparen(mut node: Node<'_>) -> Node<'_> {
    while node.kind() == "parenthesized_expression" {
        match named(node).as_slice() {
            [inner] => node = *inner,
            _ => break,
        }
    }
    node
}

/// `(0, f)` → `f`; `Object(f)` (webpack 4) → `f`. Anything else as it is.
fn unwrap_callee<'t>(callee: Node<'t>, col: &Collector<'_>) -> Node<'t> {
    let node = unparen(callee);
    if node.kind() == "sequence_expression" {
        let parts = named(node);
        if parts.len() == 2 && parts[0].kind() == "number" && col.text(parts[0]) == "0" {
            return unparen(parts[1]);
        }
    }
    if node.kind() == "call_expression" {
        if let (Some(f), Some(args)) = (
            node.child_by_field_name("function"),
            node.child_by_field_name("arguments"),
        ) {
            if f.kind() == "identifier" && col.text(f) == "Object" {
                if let [arg] = named(args).as_slice() {
                    return unparen(*arg);
                }
            }
        }
    }
    node
}

/// The property a member or string subscript names: `a.b` → `b`, `a["b"]` → `b`.
fn property_name(node: Node<'_>, col: &Collector<'_>) -> Option<String> {
    match node.kind() {
        "member_expression" => node
            .child_by_field_name("property")
            .map(|p| col.text(p).to_string()),
        "subscript_expression" => {
            let index = node.child_by_field_name("index")?;
            (index.kind() == "string")
                .then(|| col.text(index).trim_matches(['"', '\'']).to_string())
        }
        _ => None,
    }
}

/// The label a bundler's call shape stands for. `(0, ns.useEffect)` and
/// `(0, ns["useEffect"])` are calls of a named import, so the label is its
/// name alone, as in the original `useEffect(...)`.
///
/// A direct call on an import binding, `react__WEBPACK_IMPORTED_MODULE_0__.useEffect(…)`,
/// is a namespace call in the original (`React.useEffect(…)`), whose local
/// name the bundler dropped: it keeps the plain label, so it can never take
/// the ID of a `useEffect(…)` call in the same file.
pub(crate) fn callee_label(callee: Node<'_>, col: &Collector<'_>) -> Option<String> {
    let inner = unwrap_callee(callee, col);
    if inner == unparen(callee) {
        return None;
    }
    if let Some(name) = property_name(inner, col) {
        return Some(name);
    }
    (inner.kind() == "identifier").then(|| col.text(inner).to_string())
}

/// The function a call runs, as a bare name: `jsxDEV` for
/// `(0, x.jsxDEV)`, `_jsx`, `React.createElement` and so on.
fn callee_name(callee: Node<'_>, col: &Collector<'_>) -> Option<String> {
    let inner = unwrap_callee(callee, col);
    match inner.kind() {
        "identifier" => Some(col.text(inner).to_string()),
        _ => property_name(inner, col),
    }
}

fn is_jsx_factory(name: &str) -> bool {
    matches!(
        name.trim_start_matches('_'),
        "jsx" | "jsxs" | "jsxDEV" | "createElement"
    )
}

/// `"{key} callback"` for a function that is a prop in compiled JSX:
/// `jsx("button", { onClick: () => … })` is `<button onClick={() => …}>`.
pub(crate) fn jsx_prop_name(func: Node<'_>, col: &Collector<'_>) -> Option<String> {
    let mut value = func;
    while let Some(p) = value
        .parent()
        .filter(|p| p.kind() == "parenthesized_expression")
    {
        value = p;
    }
    let pair = value.parent().filter(|p| p.kind() == "pair")?;
    if pair.child_by_field_name("value") != Some(value) {
        return None;
    }
    let object = pair.parent().filter(|o| o.kind() == "object")?;
    let args = object.parent().filter(|a| a.kind() == "arguments")?;
    if named(args).get(1) != Some(&object) {
        return None;
    }
    let call = args.parent().filter(|c| c.kind() == "call_expression")?;
    let name = callee_name(call.child_by_field_name("function")?, col)?;
    if !is_jsx_factory(&name) {
        return None;
    }
    let key = col.text(pair.child_by_field_name("key")?);
    let key = key.trim_matches(['"', '\'']);
    Some(format!("{key} callback"))
}

/// A name or a chain of property reads: `x`, `ns.x`, `ns["x"]`.
fn is_binding(node: Node<'_>) -> bool {
    let node = unparen(node);
    match node.kind() {
        "identifier" => true,
        "member_expression" => node.child_by_field_name("object").is_some_and(is_binding),
        "subscript_expression" => {
            node.child_by_field_name("object").is_some_and(is_binding)
                && node
                    .child_by_field_name("index")
                    .is_some_and(|i| i.kind() == "string" || i.kind() == "number")
        }
        _ => false,
    }
}

/// The getter shape: an arrow with no parameters whose body is a binding,
/// `() => x`, `() => (/* binding */ x)`, `() => (/* reexport */ ns.x)`.
fn is_getter(func: Node<'_>) -> bool {
    if func.kind() != "arrow_function" {
        return false;
    }
    let no_params = func.child_by_field_name("parameter").is_none()
        && func
            .child_by_field_name("parameters")
            .is_some_and(|p| named(p).is_empty());
    let returns_binding = func.child_by_field_name("body").is_some_and(is_binding);
    no_params && returns_binding
}

/// The call an argument (or something inside an argument) belongs to.
fn call_of_argument(arg: Node<'_>) -> Option<Node<'_>> {
    let args = arg.parent().filter(|a| a.kind() == "arguments")?;
    args.parent().filter(|c| c.kind() == "call_expression")
}

/// The property name of the member expression a call is made on.
fn member_callee(call: Node<'_>, col: &Collector<'_>) -> Option<String> {
    let f = unparen(call.child_by_field_name("function")?);
    (f.kind() == "member_expression")
        .then(|| property_name(f, col))
        .flatten()
}

/// An export getter of a bundler's module system, which is never a block:
/// webpack's `__webpack_require__.d(exports, { name: () => name })` and
/// Turbopack's `__turbopack_context__.s(["name", () => name])` (minified, the
/// objects are renamed, so only the `.d` / `.s` call shape is checked). Only
/// the getter shape is dropped there; any other function stays a block.
pub(crate) fn is_export_getter(func: Node<'_>, col: &Collector<'_>) -> bool {
    if !is_getter(func) {
        return false;
    }
    let Some(parent) = func.parent() else {
        return false;
    };
    // `list` is argument `n` (from 0) of a `.name(…)` call that has one of
    // `count` arguments.
    let nth_argument = |list: Node<'_>, name: &str, n: usize, count: &[usize]| {
        call_of_argument(list).is_some_and(|call| {
            let args = call
                .child_by_field_name("arguments")
                .map(named)
                .unwrap_or_default();
            member_callee(call, col).as_deref() == Some(name)
                && count.contains(&args.len())
                && args.get(n) == Some(&list)
        })
    };
    match parent.kind() {
        // webpack: `.d(exports, {…})`, the getters object second.
        "pair" => parent
            .parent()
            .filter(|o| o.kind() == "object")
            .is_some_and(|o| nth_argument(o, "d", 1, &[2])),
        // Turbopack: `.s([…])`, or `.s([…], moduleId)` minified.
        "array" => nth_argument(parent, "s", 0, &[1, 2]),
        _ => false,
    }
}

/// Byte ranges (quotes included) of the double-quoted string literal in each
/// `eval("…")` and `eval(f("…"))` call: the modules of webpack's `eval`
/// devtools (`eval(__webpack_require__.ts("…"))` with Trusted Types, as in
/// Next.js). Only nodes around an `eval(` in the text are visited.
pub fn eval_string_literals(text: &str) -> Vec<Range<usize>> {
    let sites: Vec<usize> = text.match_indices("eval(").map(|(i, _)| i).collect();
    if sites.is_empty() {
        return Vec::new();
    }
    let Ok(tree) = crate::parse(crate::Lang::JavaScript, text) else {
        return Vec::new();
    };
    let src = text.as_bytes();
    let has_site = |n: Node<'_>| {
        let i = sites.partition_point(|&s| s < n.start_byte());
        sites.get(i).is_some_and(|&s| s < n.end_byte())
    };
    fn string_arg(call: Node<'_>) -> Option<Node<'_>> {
        match named(call.child_by_field_name("arguments")?).as_slice() {
            [one] => Some(*one),
            _ => None,
        }
    }
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if !has_site(node) {
            continue;
        }
        if node.kind() == "call_expression"
            && node
                .child_by_field_name("function")
                .is_some_and(|f| f.kind() == "identifier" && f.utf8_text(src).ok() == Some("eval"))
        {
            let lit = string_arg(node).and_then(|arg| match arg.kind() {
                "string" => Some(arg),
                "call_expression" => string_arg(arg).filter(|s| s.kind() == "string"),
                _ => None,
            });
            if let Some(lit) = lit.filter(|l| src.get(l.start_byte()) == Some(&b'"')) {
                out.push(lit.start_byte()..lit.end_byte());
                continue;
            }
        }
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
    out.sort_by_key(|r| r.start);
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use crate::{Lang, scan_generated, scan_source};

    const REACT_APP: &str = include_str!("../testdata/generated/react-App.tsx");
    const REACT_APP_EVAL: &str = include_str!("../testdata/generated/react-App.eval.js");
    const REACT_HELP: &str = include_str!("../testdata/generated/react-Help.tsx");
    const REACT_HELP_EVAL: &str = include_str!("../testdata/generated/react-Help.eval.js");
    const NEXT_CART: &str = include_str!("../testdata/generated/next-Cart.tsx");
    const NEXT_CART_EVAL: &str = include_str!("../testdata/generated/next-Cart.eval.js");

    /// Original block names whose IDs the served module does not have.
    fn missing(orig: &str, lang: Lang, served: &str, path: &str) -> (usize, Vec<String>) {
        let o = scan_source("web", path, lang, orig).unwrap();
        let g = scan_generated("web", path, Lang::JavaScript, served).unwrap();
        let ids: HashSet<&str> = g.blocks.iter().map(|b| b.id.as_str()).collect();
        let miss = o
            .blocks
            .iter()
            .filter(|b| !ids.contains(b.id.as_str()))
            .map(|b| b.qualified_name.clone())
            .collect();
        (o.blocks.len(), miss)
    }

    #[test]
    fn webpack_eval_modules_keep_every_original_id() {
        // webpack 5 `eval` devtool output of a React + TypeScript app (babel).
        // Plain scanning matched 12 of 18 App.tsx IDs: export getters took
        // ordinal 0, and `(0, ns.useEffect)` / JSX props got other names.
        let (n, miss) = missing(REACT_APP, Lang::Tsx, REACT_APP_EVAL, "src/App.tsx");
        assert_eq!((n, miss), (18, Vec::<String>::new()));
        let (n, miss) = missing(REACT_HELP, Lang::Tsx, REACT_HELP_EVAL, "src/Help.tsx");
        assert_eq!((n, miss), (4, Vec::<String>::new()));
        // The same served text scanned as an original file still differs.
        let plain = scan_source("web", "src/App.tsx", Lang::JavaScript, REACT_APP_EVAL).unwrap();
        let orig = scan_source("web", "src/App.tsx", Lang::Tsx, REACT_APP).unwrap();
        let ids: HashSet<&str> = plain.blocks.iter().map(|b| b.id.as_str()).collect();
        let same = orig
            .blocks
            .iter()
            .filter(|b| ids.contains(b.id.as_str()))
            .count();
        assert_eq!(same, 12);
    }

    #[test]
    fn next_swc_modules_miss_only_the_named_hook_callback() {
        // Next.js wraps hook callbacks as `{"Cart.useEffect": () => …}["Cart.useEffect"]`;
        // its served modules always carry a source map, so name matching is
        // only the fallback there.
        let (n, miss) = missing(NEXT_CART, Lang::Tsx, NEXT_CART_EVAL, "app/Cart.tsx");
        assert_eq!(n, 13);
        assert_eq!(miss, vec!["Cart/useEffect callback".to_string()]);
    }

    #[test]
    fn export_getters_are_not_blocks() {
        let webpack = "__webpack_require__.d(__webpack_exports__, {\n  fmt: () => (/* binding */ fmt),\n  \"default\": () => (/* binding */ App)\n});\nconst fmt = (n) => { return n; };\n";
        let g = scan_generated("web", "a.js", Lang::JavaScript, webpack).unwrap();
        let names: Vec<(&str, u32)> = g
            .blocks
            .iter()
            .map(|b| (b.qualified_name.as_str(), b.ordinal))
            .collect();
        assert_eq!(names, vec![("fmt", 0)]);
        // Turbopack, in dev and minified.
        let dev = "__turbopack_context__.s([\n    \"default\",\n    ()=>Cart\n]);\nfunction Cart() { return 1; }\n";
        let g = scan_generated("web", "a.js", Lang::JavaScript, dev).unwrap();
        assert_eq!(g.blocks.len(), 1);
        assert_eq!(g.blocks[0].qualified_name, "Cart");
        let prod = "a.s([\"default\",0,function(){return 1},\"x\",()=>b],70111)";
        let g = scan_generated("web", "a.js", Lang::JavaScript, prod).unwrap();
        assert_eq!(g.blocks.len(), 1, "the inline component stays a block");
        // An original file keeps every arrow.
        let o = scan_source("web", "a.js", Lang::JavaScript, webpack).unwrap();
        assert_eq!(o.blocks.len(), 3);
        // Re-exports read a property of the imported module.
        let reexport = "__webpack_require__.d(__webpack_exports__, {\n  fmt: () => (/* reexport safe */ _util__WEBPACK_IMPORTED_MODULE_0__.fmt),\n  x: () => (_m[\"x\"])\n});\n";
        let g = scan_generated("web", "a.js", Lang::JavaScript, reexport).unwrap();
        assert!(g.blocks.is_empty(), "{:?}", g.blocks);
    }

    #[test]
    fn user_functions_in_d_and_s_calls_stay_blocks() {
        let names = |src: &str| -> Vec<String> {
            scan_generated("web", "a.js", Lang::JavaScript, src)
                .unwrap()
                .blocks
                .iter()
                .map(|b| b.qualified_name.clone())
                .collect()
        };
        // Arrows with a body, or with parameters, are code, not getters.
        let src = "store.d(state, {\n  load: () => { fetchAll(); },\n  pick: () => pick(1),\n  by: (id) => id\n});\nlist.s([\"a\", () => go(), function () { run(); }]);\n";
        assert_eq!(
            names(src),
            vec![
                "load",
                "pick",
                "by",
                "<anonymous> callback",
                "<anonymous> callback"
            ]
        );
        // The getter shape outside the bundlers' call shapes stays a block:
        // `.d({…})` with one argument, `.s(x, […])`, `.d(x, {…}, y)`.
        for src in [
            "api.d({ get: () => value });",
            "api.s(x, [\"a\", () => value]);",
            "api.d(x, { get: () => value }, y);",
        ] {
            assert_eq!(names(src).len(), 1, "{src}");
        }
    }

    #[test]
    fn compiled_calls_keep_their_original_names() {
        let src = r#"function App() {
  (0, react__WEBPACK_IMPORTED_MODULE_0__.useEffect)(() => { go(); }, []);
  (0, __TURBOPACK__imported__module__x["useMemo"])(() => { go(); });
  (0, _react.useCallback)(function () { go(); });
  react__WEBPACK_IMPORTED_MODULE_0__.useState(() => { go(); });
  Object(react__WEBPACK_IMPORTED_MODULE_0__["useLayoutEffect"])(() => { go(); });
  return (0, _jsxDevRuntime.jsxDEV)("button", { onClick: () => { go(); }, "data-x": () => 1, children: "x" });
}
const el = React.createElement("a", { onMouseOver: function () { go(); } });
const el2 = _jsx("a", { onFocus: e => go(e) });
"#;
        let g = scan_generated("web", "a.js", Lang::JavaScript, src).unwrap();
        let names: Vec<&str> = g.blocks.iter().map(|b| b.qualified_name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "App",
                "App/useEffect callback",
                "App/useMemo callback",
                "App/useCallback callback",
                // A namespace call (`React.useState`): the plain label.
                "App/.useState callback",
                "App/useLayoutEffect callback",
                "App/onClick callback",
                "App/data-x callback",
                "onMouseOver callback",
                "onFocus callback",
            ]
        );
    }

    #[test]
    fn namespace_calls_do_not_take_the_ids_of_named_import_calls() {
        // One file calls `React.useEffect` and the named import `useEffect`.
        let orig = "import * as React from 'react';
import { useEffect } from 'react';

export function Ns() {
  const [n, setN] = React.useState(() => 1);
  React.useEffect(() => {
    setN(2);
  }, []);
  useEffect(() => {
    console.log('bare');
  }, []);
  return <p>{n}</p>;
}
";
        // Its module under webpack 5.113's `eval` devtool (Babel), decoded.
        let served = "__webpack_require__.r(__webpack_exports__);
/* harmony export */ __webpack_require__.d(__webpack_exports__, {
/* harmony export */   Ns: () => (/* binding */ Ns)
/* harmony export */ });
/* harmony import */ var react__WEBPACK_IMPORTED_MODULE_0__ = __webpack_require__(/*! react */ \"./node_modules/react/index.js\");
/* harmony import */ var react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__ = __webpack_require__(/*! react/jsx-dev-runtime */ \"./node_modules/react/jsx-dev-runtime.js\");



function Ns() {
  const [n, setN] = react__WEBPACK_IMPORTED_MODULE_0__.useState(() => 1);
  react__WEBPACK_IMPORTED_MODULE_0__.useEffect(() => {
    setN(2);
  }, []);
  (0,react__WEBPACK_IMPORTED_MODULE_0__.useEffect)(() => {
    console.log('bare');
  }, []);
  return /*#__PURE__*/(0,react_jsx_dev_runtime__WEBPACK_IMPORTED_MODULE_1__.jsxDEV)(\"p\", {
    children: n
  }, void 0, false);
}

//# sourceURL=webpack://react-webpack-probe/./src/Ns.tsx?
";
        let o = scan_source("web", "src/Ns.tsx", Lang::Tsx, orig).unwrap();
        let g = scan_generated("web", "src/Ns.tsx", Lang::JavaScript, served).unwrap();
        // The code of each served block that takes an original ID, and the
        // code of that original block.
        let pairs: Vec<(&str, &str)> = g
            .blocks
            .iter()
            .filter_map(|gb| {
                let ob = o.blocks.iter().find(|ob| ob.id == gb.id)?;
                Some((
                    &served[gb.start_byte..gb.end_byte],
                    &orig[ob.start_byte..ob.end_byte],
                ))
            })
            .collect();
        assert_eq!(pairs.len(), 2, "Ns() and the named import's callback");
        assert!(pairs[0].0.starts_with("function Ns()"));
        assert!(pairs[0].1.starts_with("function Ns()"));
        // Before, the `React.useEffect` callback (`setN(2)`) took this ID.
        assert!(pairs[1].0.contains("console.log('bare')"), "{}", pairs[1].0);
        assert!(pairs[1].1.contains("console.log('bare')"), "{}", pairs[1].1);
    }

    #[test]
    fn eval_literals_are_found_in_webpack_and_next_chunks() {
        let main = include_str!("../../rd-gateway/testdata/webpack-eval-main.js");
        let found = super::eval_string_literals(main);
        assert_eq!(found.len(), 3, "App, index and react/index");
        for r in &found {
            let module: String = serde_json::from_str(&main[r.clone()]).unwrap();
            assert!(module.contains("//# sourceURL=webpack://"), "{module}");
        }
        let next = include_str!("../../rd-gateway/testdata/next-webpack-page.js");
        let found = super::eval_string_literals(next);
        assert_eq!(found.len(), 5);
        assert!(next[found[0].clone()].contains("app/Cart.tsx"));
        // Not an eval of a literal: left alone.
        assert!(super::eval_string_literals("eval(code); eval('x'); f(\"eval(\")").is_empty());
        assert_eq!(super::eval_string_literals("eval(\"1\")"), vec![5..8]);
    }
}
