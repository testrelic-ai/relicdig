// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Content-Security-Policy rewriting, so the injected prelude may run and may
//! send its hits to the gateway's own origin.
//!
//! - The prelude is an inline `<script>`. When the policy that governs inline
//!   script elements (`script-src-elem`, else `script-src`, else
//!   `default-src`) would block it, the prelude's `'sha256-…'` hash is added.
//!   A directive that already allows inline scripts (`'unsafe-inline'` with no
//!   nonce, hash or `'strict-dynamic'`) is left alone: adding a hash would
//!   switch `'unsafe-inline'` off for the app's own inline scripts.
//! - Hits are POSTed to the page's origin. When `connect-src` (else
//!   `default-src`) does not allow `'self'`, it is added.

use sha2::{Digest, Sha256};

/// `'sha256-<base64>'` of a script's text, as CSP expects it.
pub fn script_hash(script: &str) -> String {
    let digest = Sha256::digest(script.as_bytes());
    format!("'sha256-{}'", crate::srcmap::base64_encode(&digest))
}

struct Directive {
    name: String,
    sources: Vec<String>,
}

fn parse(policy: &str) -> Vec<Directive> {
    policy
        .split(';')
        .filter_map(|d| {
            let mut parts = d.split_ascii_whitespace();
            let name = parts.next()?.to_ascii_lowercase();
            Some(Directive {
                name,
                sources: parts.map(str::to_string).collect(),
            })
        })
        .collect()
}

fn render(dirs: &[Directive]) -> String {
    dirs.iter()
        .map(|d| {
            if d.sources.is_empty() {
                d.name.clone()
            } else {
                format!("{} {}", d.name, d.sources.join(" "))
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn has(sources: &[String], token: &str) -> bool {
    sources.iter().any(|s| s.eq_ignore_ascii_case(token))
}

fn allows_inline(sources: &[String]) -> bool {
    let lower: Vec<String> = sources.iter().map(|s| s.to_ascii_lowercase()).collect();
    lower.iter().any(|s| s == "'unsafe-inline'")
        && !lower.iter().any(|s| {
            s.starts_with("'nonce-")
                || s.starts_with("'sha256-")
                || s.starts_with("'sha384-")
                || s.starts_with("'sha512-")
                || s == "'strict-dynamic'"
        })
}

fn allows_self(sources: &[String]) -> bool {
    has(sources, "'self'") || has(sources, "*")
}

/// Add `source` to a directive, dropping `'none'` (which cannot be combined).
fn add(sources: &mut Vec<String>, source: &str) {
    sources.retain(|s| !s.eq_ignore_ascii_case("'none'"));
    if !has(sources, source) {
        sources.push(source.to_string());
    }
}

fn find(dirs: &[Directive], name: &str) -> Option<usize> {
    dirs.iter().position(|d| d.name == name)
}

/// Rewrite one policy so the prelude (with hash `hash`) can run and report.
fn rewrite_one(policy: &str, hash: &str) -> String {
    let mut dirs = parse(policy);
    if dirs.is_empty() {
        return policy.to_string();
    }
    let default = find(&dirs, "default-src");

    // Inline script elements.
    let script = find(&dirs, "script-src-elem").or_else(|| find(&dirs, "script-src"));
    match script {
        Some(i) => {
            if !allows_inline(&dirs[i].sources) {
                add(&mut dirs[i].sources, hash);
            }
        }
        None => {
            if let Some(d) = default {
                if !allows_inline(&dirs[d].sources) {
                    let mut sources = dirs[d].sources.clone();
                    add(&mut sources, hash);
                    dirs.push(Directive {
                        name: "script-src".into(),
                        sources,
                    });
                }
            }
        }
    }

    // Hits go to the page's own origin.
    match find(&dirs, "connect-src") {
        Some(i) => {
            if !allows_self(&dirs[i].sources) {
                add(&mut dirs[i].sources, "'self'");
            }
        }
        None => {
            if let Some(d) = default {
                if !allows_self(&dirs[d].sources) {
                    let mut sources = dirs[d].sources.clone();
                    add(&mut sources, "'self'");
                    dirs.push(Directive {
                        name: "connect-src".into(),
                        sources,
                    });
                }
            }
        }
    }
    render(&dirs)
}

/// Rewrite a header value, which may hold several comma-separated policies.
pub fn allow_prelude(header: &str, hash: &str) -> String {
    header
        .split(',')
        .map(|p| rewrite_one(p.trim(), hash))
        .collect::<Vec<_>>()
        .join(", ")
}

fn attr_value(tag: &str, lower: &str, name: &str) -> Option<(usize, usize, char)> {
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        let before_ok = at == 0 || lower.as_bytes()[at - 1].is_ascii_whitespace();
        let mut p = at + name.len();
        let bytes = tag.as_bytes();
        while p < bytes.len() && bytes[p].is_ascii_whitespace() {
            p += 1;
        }
        if before_ok && p < bytes.len() && bytes[p] == b'=' {
            p += 1;
            while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            let quote = *bytes.get(p)? as char;
            if quote == '"' || quote == '\'' {
                let start = p + 1;
                let end = tag[start..].find(quote).map(|e| start + e)?;
                return Some((start, end, quote));
            }
            let start = p;
            let end = tag[start..]
                .find(|c: char| c.is_ascii_whitespace() || c == '>')
                .map(|e| start + e)
                .unwrap_or(tag.len());
            return Some((start, end, ' '));
        }
        from = at + name.len();
    }
    None
}

fn html_unescape(s: &str) -> String {
    s.replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&apos;", "'")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

/// Rewrite every `<meta http-equiv="Content-Security-Policy" content="…">` tag.
pub fn rewrite_meta(html: &str, hash: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len() + 128);
    let mut last = 0;
    let mut from = 0;
    while let Some(i) = lower[from..].find("<meta") {
        let start = from + i;
        let Some(end) = lower[start..].find('>').map(|e| start + e + 1) else {
            break;
        };
        from = end;
        let tag = &html[start..end];
        let tag_lower = &lower[start..end];
        let Some((hs, he, _)) = attr_value(tag, tag_lower, "http-equiv") else {
            continue;
        };
        if !tag_lower[hs..he]
            .trim()
            .eq_ignore_ascii_case("content-security-policy")
        {
            continue;
        }
        let Some((cs, ce, quote)) = attr_value(tag, tag_lower, "content") else {
            continue;
        };
        let policy = html_unescape(&tag[cs..ce]);
        let mut new = allow_prelude(&policy, hash);
        new = match quote {
            '"' => new.replace('"', "&quot;"),
            '\'' => new.replace('\'', "&#39;"),
            _ => format!("\"{}\"", new.replace('"', "&quot;")),
        };
        out.push_str(&html[last..start + cs]);
        out.push_str(&new);
        out.push_str(&html[start + ce..end]);
        last = end;
    }
    out.push_str(&html[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "'sha256-abc='";

    #[test]
    fn adds_the_hash_where_inline_scripts_are_blocked() {
        assert_eq!(
            allow_prelude("script-src 'self'; img-src *", H),
            "script-src 'self' 'sha256-abc='; img-src *"
        );
        assert_eq!(
            allow_prelude("default-src 'self'", H),
            "default-src 'self'; script-src 'self' 'sha256-abc='"
        );
        assert_eq!(
            allow_prelude("script-src 'nonce-x' 'unsafe-inline' 'strict-dynamic'", H),
            "script-src 'nonce-x' 'unsafe-inline' 'strict-dynamic' 'sha256-abc='"
        );
        assert_eq!(
            allow_prelude("script-src-elem 'self'; script-src 'self'", H),
            "script-src-elem 'self' 'sha256-abc='; script-src 'self'"
        );
    }

    #[test]
    fn leaves_inline_friendly_policies_alone() {
        assert_eq!(
            allow_prelude("script-src 'self' 'unsafe-inline'", H),
            "script-src 'self' 'unsafe-inline'"
        );
        assert_eq!(allow_prelude("img-src 'self'", H), "img-src 'self'");
    }

    #[test]
    fn lets_hits_reach_the_gateway() {
        assert_eq!(
            allow_prelude("default-src 'none'; script-src 'unsafe-inline'", H),
            "default-src 'none'; script-src 'unsafe-inline'; connect-src 'self'"
        );
        assert_eq!(
            allow_prelude("connect-src https://api.example.com", H),
            "connect-src https://api.example.com 'self'"
        );
        assert_eq!(
            allow_prelude("script-src 'none'", H),
            "script-src 'sha256-abc='"
        );
    }

    #[test]
    fn several_policies_in_one_header() {
        assert_eq!(
            allow_prelude("script-src 'self', default-src 'self'", H),
            "script-src 'self' 'sha256-abc=', default-src 'self'; script-src 'self' 'sha256-abc='"
        );
    }

    #[test]
    fn meta_tags() {
        let html = r#"<head><meta charset="utf-8"><META HTTP-EQUIV="Content-Security-Policy" CONTENT="script-src 'self'"><title>x</title>"#;
        assert_eq!(
            rewrite_meta(html, H),
            r#"<head><meta charset="utf-8"><META HTTP-EQUIV="Content-Security-Policy" CONTENT="script-src 'self' 'sha256-abc='"><title>x</title>"#
        );
        let single =
            "<meta http-equiv='content-security-policy' content='script-src &#39;self&#39;'>";
        assert_eq!(
            rewrite_meta(single, H),
            "<meta http-equiv='content-security-policy' content='script-src &#39;self&#39; &#39;sha256-abc=&#39;'>"
        );
        let other = r#"<meta name="viewport" content="width=device-width">"#;
        assert_eq!(rewrite_meta(other, H), other);
    }

    #[test]
    fn hash_format() {
        // sha256("") in base64
        assert_eq!(
            script_hash(""),
            "'sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU='"
        );
    }
}
