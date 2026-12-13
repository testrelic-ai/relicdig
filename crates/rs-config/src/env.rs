// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! `${ENV}` expansion and typed-in secret detection.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// Placeholders filled in per stack at run time, never from the environment.
pub const RUNTIME_VARS: &[&str] = &["PORT", "RS_WORKER"];

/// A `${VAR}` that is not set and has no default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unset {
    pub path: String,
    pub var: String,
}

/// Expand `${VAR}` and `${VAR:-default}` in one string. `$${` stays a literal `${`.
pub fn expand_str(
    s: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
    missing: &mut Vec<String>,
) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        if let Some(tail) = after.strip_prefix("$${") {
            out.push_str("${");
            rest = tail;
            continue;
        }
        if let Some(body_start) = after.strip_prefix("${") {
            if let Some(end) = body_start.find('}') {
                let body = &body_start[..end];
                let (name, default) = match body.split_once(":-") {
                    Some((n, d)) => (n, Some(d)),
                    None => (body, None),
                };
                if RUNTIME_VARS.contains(&name) {
                    out.push_str(&after[..end + 3]);
                } else {
                    match lookup(name).filter(|v| !v.is_empty()) {
                        Some(v) => out.push_str(&v),
                        None => match default {
                            Some(d) => out.push_str(d),
                            None => missing.push(name.to_string()),
                        },
                    }
                }
                rest = &body_start[end + 1..];
                continue;
            }
        }
        out.push('$');
        rest = &after[1..];
    }
    out.push_str(rest);
    out
}

/// Expand every string in the tree; return the `${VAR}`s that were unset.
pub fn expand_tree(
    v: &mut Value,
    path: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
    unset: &mut Vec<Unset>,
) {
    match v {
        Value::String(s) => {
            let mut missing = Vec::new();
            *s = expand_str(s, lookup, &mut missing);
            unset.extend(missing.into_iter().map(|var| Unset {
                path: path.to_string(),
                var,
            }));
        }
        Value::Array(items) => {
            for (i, item) in items.iter_mut().enumerate() {
                expand_tree(item, &format!("{path}[{i}]"), lookup, unset);
            }
        }
        Value::Object(map) => {
            for (k, item) in map.iter_mut() {
                let p = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                expand_tree(item, &p, lookup, unset);
            }
        }
        _ => {}
    }
}

static TOKEN_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(ghp_|gho_|ghu_|ghs_|ghr_|github_pat_)[A-Za-z0-9_]{16,}|glpat-[A-Za-z0-9_\-]{16,}|ATATT[A-Za-z0-9_\-=]{20,}|xox[abpr]-[A-Za-z0-9\-]{10,}")
        .expect("valid regex")
});
static JWT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"eyJ[A-Za-z0-9_\-]{8,}\.eyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}")
        .expect("valid regex")
});
static LONG_B64: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+_\-]{40,}={0,2}$").expect("valid regex"));

/// True when a value typed into the config looks like a credential.
pub fn looks_like_secret(value: &str) -> bool {
    // `${VAR}` references are the right way to pass secrets.
    let without_refs = Regex::new(r"\$\{[^}]*\}")
        .expect("valid regex")
        .replace_all(value, "");
    let v = without_refs.trim();
    if TOKEN_PREFIX.is_match(v) || JWT.is_match(v) {
        return true;
    }
    if LONG_B64.is_match(v) {
        let all_hex = v.chars().all(|c| c.is_ascii_hexdigit());
        let has_upper = v.chars().any(|c| c.is_ascii_uppercase());
        let has_lower = v.chars().any(|c| c.is_ascii_lowercase());
        let has_digit = v.chars().any(|c| c.is_ascii_digit());
        return !all_hex && has_upper && has_lower && has_digit;
    }
    false
}

/// Paths of every string value that looks like a credential.
pub fn find_secrets(v: &Value, path: &str, out: &mut Vec<String>) {
    match v {
        Value::String(s) if looks_like_secret(s) => out.push(path.to_string()),
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                find_secrets(item, &format!("{path}[{i}]"), out);
            }
        }
        Value::Object(map) => {
            for (k, item) in map {
                let p = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                find_secrets(item, &p, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(name: &str) -> Option<String> {
        match name {
            "API_DB_URL" => Some("postgres://db/shop".into()),
            "EMPTY" => Some(String::new()),
            _ => None,
        }
    }

    #[test]
    fn expands_defaults_and_keeps_runtime_vars() {
        let mut missing = Vec::new();
        let s = expand_str(
            "${API_DB_URL}_${RS_WORKER} --port ${PORT} ${NOPE:-x} ${EMPTY:-d} $${LIT} $5",
            &env,
            &mut missing,
        );
        assert_eq!(
            s,
            "postgres://db/shop_${RS_WORKER} --port ${PORT} x d ${LIT} $5"
        );
        assert!(missing.is_empty());
        expand_str("${NOPE}", &env, &mut missing);
        assert_eq!(missing, ["NOPE"]);
    }

    #[test]
    fn secret_detection() {
        assert!(looks_like_secret(
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789"
        ));
        assert!(looks_like_secret("glpat-abcdefghijklmnopqrst"));
        assert!(looks_like_secret(
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijk"
        ));
        assert!(looks_like_secret(
            "Zm9vYmFyQmF6UXV4MTIzNDU2Nzg5MGFiY2RlZmdoaWpr"
        ));
        // a full commit SHA is a legitimate ref
        assert!(!looks_like_secret(
            "9f3c2a1b4d5e6f708192a3b4c5d6e7f8091a2b3c"
        ));
        assert!(!looks_like_secret("${GITHUB_TOKEN}"));
        assert!(!looks_like_secret("npx playwright test"));
        assert!(!looks_like_secret(
            "src/components/checkout/PaymentFormHandlers2/index"
        ));
    }
}
