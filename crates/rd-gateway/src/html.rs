// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! A small HTML tag scanner: just enough of the HTML tokenizer to find real
//! start tags. It skips comments, `<!…>`/`<?…>` declarations and the text of
//! raw-text elements (`<script>`, `<style>`, `<textarea>`, `<title>`, …), and
//! it reads quoted attribute values whole, so a `>` or a tag name inside one
//! is never taken for markup.
//!
//! It works on bytes: every byte it looks for is ASCII, so documents in any
//! ASCII-compatible charset (UTF-8, Latin-1, Shift_JIS, …) pass through it
//! unchanged.

/// Elements whose content is text up to their own end tag.
const RAW_TEXT: &[&str] = &[
    "script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes",
];

/// One start tag, `<name …>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tag {
    /// Byte of the `<`.
    pub start: usize,
    /// Byte just past the closing `>`.
    pub end: usize,
    /// Lower-case element name.
    pub name: String,
}

/// One attribute of a start tag, with byte ranges into the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attr {
    /// Lower-case attribute name.
    pub name: String,
    /// The value, without its quotes (empty range when there is no value).
    pub value: (usize, usize),
    /// `"`, `'`, or `None` for an unquoted (or missing) value.
    pub quote: Option<u8>,
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn starts_with_ci(hay: &[u8], at: usize, needle: &[u8]) -> bool {
    hay.len() >= at + needle.len() && hay[at..at + needle.len()].eq_ignore_ascii_case(needle)
}

fn find(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from >= hay.len() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| from + i)
}

/// Parse the attributes of the start tag at `doc[start..]`, whose name ends at
/// `name_end`. Returns them and the byte just past the tag's `>` (or the end of
/// the document when it is never closed).
fn attributes(doc: &[u8], name_end: usize) -> (Vec<Attr>, usize) {
    let mut attrs = Vec::new();
    let mut p = name_end;
    let n = doc.len();
    loop {
        while p < n && (is_space(doc[p]) || doc[p] == b'/') {
            p += 1;
        }
        if p >= n {
            return (attrs, n);
        }
        if doc[p] == b'>' {
            return (attrs, p + 1);
        }
        // Attribute name: up to space, `/`, `>` or `=` (a leading `=` belongs to it).
        let name_start = p;
        p += 1;
        while p < n && !is_space(doc[p]) && !matches!(doc[p], b'/' | b'>' | b'=') {
            p += 1;
        }
        let name = String::from_utf8_lossy(&doc[name_start..p]).to_ascii_lowercase();
        let mut q = p;
        while q < n && is_space(doc[q]) {
            q += 1;
        }
        if q >= n || doc[q] != b'=' {
            attrs.push(Attr {
                name,
                value: (p, p),
                quote: None,
            });
            continue;
        }
        q += 1;
        while q < n && is_space(doc[q]) {
            q += 1;
        }
        if q < n && (doc[q] == b'"' || doc[q] == b'\'') {
            let quote = doc[q];
            let vs = q + 1;
            let ve = doc[vs..]
                .iter()
                .position(|b| *b == quote)
                .map_or(n, |i| vs + i);
            attrs.push(Attr {
                name,
                value: (vs, ve),
                quote: Some(quote),
            });
            p = (ve + 1).min(n);
        } else {
            let vs = q;
            let mut ve = q;
            while ve < n && !is_space(doc[ve]) && doc[ve] != b'>' {
                ve += 1;
            }
            attrs.push(Attr {
                name,
                value: (vs, ve),
                quote: None,
            });
            p = ve;
        }
    }
}

/// Every start tag in the document, in order, with its attributes.
pub(crate) fn start_tags(doc: &[u8]) -> Vec<(Tag, Vec<Attr>)> {
    let n = doc.len();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(off) = doc[i.min(n)..].iter().position(|b| *b == b'<') {
        let lt = i + off;
        let next = doc.get(lt + 1).copied();
        if starts_with_ci(doc, lt, b"<!--") {
            // Comment: up to `-->` (`<!-->` and `<!--->` close at once).
            i = find(doc, lt + 4, b"-->").map_or(n, |e| e + 3);
            if starts_with_ci(doc, lt, b"<!-->") {
                i = lt + 5;
            } else if starts_with_ci(doc, lt, b"<!--->") {
                i = lt + 6;
            }
            continue;
        }
        match next {
            Some(b'!') | Some(b'?') => {
                // Doctype, CDATA outside foreign content, bogus comment.
                i = doc[lt..]
                    .iter()
                    .position(|b| *b == b'>')
                    .map_or(n, |e| lt + e + 1);
            }
            Some(b'/') => {
                // End tag: skip it whole.
                i = doc[lt..]
                    .iter()
                    .position(|b| *b == b'>')
                    .map_or(n, |e| lt + e + 1);
            }
            Some(c) if c.is_ascii_alphabetic() => {
                let mut name_end = lt + 1;
                while name_end < n
                    && !is_space(doc[name_end])
                    && !matches!(doc[name_end], b'/' | b'>')
                {
                    name_end += 1;
                }
                let name = String::from_utf8_lossy(&doc[lt + 1..name_end]).to_ascii_lowercase();
                let (attrs, end) = attributes(doc, name_end);
                i = end;
                if RAW_TEXT.contains(&name.as_str()) {
                    // Its text runs to the first `</name` that ends a tag name.
                    let close = format!("</{name}");
                    let mut from = end;
                    i = n;
                    while let Some(at) = find_ci(doc, from, close.as_bytes()) {
                        let after = doc.get(at + close.len()).copied();
                        if after.is_none_or(|b| is_space(b) || b == b'/' || b == b'>') {
                            i = at;
                            break;
                        }
                        from = at + close.len();
                    }
                }
                out.push((
                    Tag {
                        start: lt,
                        end,
                        name,
                    },
                    attrs,
                ));
            }
            _ => i = lt + 1,
        }
    }
    out
}

fn find_ci(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from >= hay.len() || needle.is_empty() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
        .map(|i| from + i)
}

/// Decode the character references a CSP value may contain.
pub(crate) fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(semi) = rest[1..].find(';').map(|j| j + 1).filter(|j| *j <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..semi];
        let ch = match ent {
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "lt" => Some('<'),
            "gt" => Some('>'),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Escape a value for an attribute quoted with `quote`.
pub(crate) fn escape(s: &str, quote: u8) -> String {
    let s = s.replace('&', "&amp;");
    match quote {
        b'\'' => s.replace('\'', "&#39;"),
        _ => s.replace('"', "&quot;"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(doc: &str) -> Vec<String> {
        start_tags(doc.as_bytes())
            .into_iter()
            .map(|(t, _)| t.name)
            .collect()
    }

    #[test]
    fn finds_start_tags_only() {
        assert_eq!(
            names("<!doctype html><html><head><title>t</title></head><body></body></html>"),
            ["html", "head", "title", "body"]
        );
    }

    #[test]
    fn skips_comments_and_raw_text() {
        let doc = "<!-- <head> --><script>const s = '<meta x><head>';</script>\
                   <style>a::before{content:'<head>'}</style><textarea><meta></textarea>\
                   <title><head></title><head>";
        assert_eq!(names(doc), ["script", "style", "textarea", "title", "head"]);
        let head = start_tags(doc.as_bytes())
            .into_iter()
            .find(|(t, _)| t.name == "head")
            .unwrap()
            .0;
        assert_eq!(&doc[head.start..head.end], "<head>");
    }

    #[test]
    fn a_script_ends_only_at_its_own_end_tag() {
        assert_eq!(
            names("<script>a = '</scripts>'; b = '<p>';</SCRIPT ><p>"),
            ["script", "p"]
        );
    }

    #[test]
    fn quoted_values_may_hold_gt() {
        let doc = r#"<head data-x="a > b" data-y='<html>'><body>"#;
        let tags = start_tags(doc.as_bytes());
        assert_eq!(
            tags.iter()
                .map(|(t, _)| t.name.as_str())
                .collect::<Vec<_>>(),
            ["head", "body"]
        );
        assert_eq!(
            &doc[tags[0].0.start..tags[0].0.end],
            r#"<head data-x="a > b" data-y='<html>'>"#
        );
        let a = &tags[0].1[0];
        assert_eq!(a.name, "data-x");
        assert_eq!(&doc[a.value.0..a.value.1], "a > b");
        assert_eq!(a.quote, Some(b'"'));
    }

    #[test]
    fn unquoted_and_bare_attributes() {
        let doc = "<meta charset=utf-8 async content=x'y>";
        let (_, attrs) = &start_tags(doc.as_bytes())[0];
        let got: Vec<(&str, &str)> = attrs
            .iter()
            .map(|a| (a.name.as_str(), &doc[a.value.0..a.value.1]))
            .collect();
        assert_eq!(
            got,
            [("charset", "utf-8"), ("async", ""), ("content", "x'y")]
        );
    }

    #[test]
    fn non_utf8_bytes_are_fine() {
        // Latin-1 "é" (0xE9) in the title.
        let doc = b"<html><head><title>caf\xe9</title></head></html>";
        let tags = start_tags(doc);
        assert_eq!(tags.len(), 3);
    }

    #[test]
    fn references_round_trip() {
        assert_eq!(
            unescape("a &amp;&#39;&#x27;&quot; &lt;b&gt; &bogus; &"),
            "a &''\" <b> &bogus; &"
        );
        assert_eq!(escape("a & 'b' \"c\"", b'"'), "a &amp; 'b' &quot;c&quot;");
        assert_eq!(escape("a & 'b'", b'\''), "a &amp; &#39;b&#39;");
    }
}
