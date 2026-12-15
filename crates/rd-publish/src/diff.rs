// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `git diff --unified=0 --no-renames` output, reduced to the lines each file
//! adds or changes on the new side.

use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Deleted,
    Modified,
}

/// One file in a diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// Repository-relative, `/`-separated; the old path for a deleted file.
    pub path: String,
    pub change: Change,
    pub binary: bool,
    /// New-side lines that were added or changed, plus the lines on either
    /// side of a pure deletion (1-based).
    pub lines: BTreeSet<u32>,
}

fn unquote(p: &str) -> String {
    // Git quotes unusual paths as C strings: "a\tb.js".
    let p = p.trim();
    if let Some(inner) = p.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = Vec::new();
        let b = inner.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'\\' && i + 1 < b.len() {
                let c = b[i + 1];
                if c.is_ascii_digit() && i + 3 < b.len() {
                    if let Ok(v) = u8::from_str_radix(&inner[i + 1..i + 4], 8) {
                        out.push(v);
                        i += 4;
                        continue;
                    }
                }
                out.push(match c {
                    b'n' => b'\n',
                    b't' => b'\t',
                    other => other,
                });
                i += 2;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    } else {
        p.to_string()
    }
}

fn strip_side(p: &str) -> Option<String> {
    let p = unquote(p);
    if p == "/dev/null" {
        return None;
    }
    Some(
        p.strip_prefix("a/")
            .or_else(|| p.strip_prefix("b/"))
            .unwrap_or(&p)
            .to_string(),
    )
}

/// `@@ -a[,b] +c[,d] @@` -> (c, d).
fn new_side(hunk: &str) -> Option<(u32, u32)> {
    let plus = hunk.split_whitespace().find(|t| t.starts_with('+'))?;
    let plus = &plus[1..];
    let (start, len) = match plus.split_once(',') {
        Some((s, l)) => (s.parse().ok()?, l.parse().ok()?),
        None => (plus.parse().ok()?, 1),
    };
    Some((start, len))
}

/// Parse `git diff --unified=0 --no-renames` output.
pub fn parse(text: &str) -> Vec<FileDiff> {
    let mut out: Vec<FileDiff> = Vec::new();
    let mut cur: Option<FileDiff> = None;
    let mut old_path: Option<String> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(f) = cur.take() {
                out.push(f);
            }
            // Fallback name from the header; `+++`/`---` lines refine it.
            let path = rest
                .rsplit_once(" b/")
                .map(|(_, b)| b.to_string())
                .unwrap_or_else(|| rest.to_string());
            cur = Some(FileDiff {
                path,
                change: Change::Modified,
                binary: false,
                lines: BTreeSet::new(),
            });
            old_path = None;
            continue;
        }
        let Some(f) = cur.as_mut() else { continue };
        if line.starts_with("new file mode") {
            f.change = Change::Added;
        } else if line.starts_with("deleted file mode") {
            f.change = Change::Deleted;
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            f.binary = true;
        } else if let Some(p) = line.strip_prefix("--- ") {
            old_path = strip_side(p);
        } else if let Some(p) = line.strip_prefix("+++ ") {
            match strip_side(p) {
                Some(new) => f.path = new,
                None => {
                    if let Some(old) = &old_path {
                        f.path = old.clone();
                    }
                }
            }
        } else if line.starts_with("@@") {
            if let Some((start, len)) = new_side(line) {
                if len == 0 {
                    // A pure deletion after new line `start`.
                    f.lines.insert(start.max(1));
                    f.lines.insert(start + 1);
                } else {
                    f.lines.extend(start..start + len);
                }
            }
        }
    }
    if let Some(f) = cur.take() {
        out.push(f);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_added_changed_deleted_and_binary_files() {
        let diff = "\
diff --git a/src/a.js b/src/a.js
index 1..2 100644
--- a/src/a.js
+++ b/src/a.js
@@ -3 +3 @@ function f() {
-  return 1;
+  return 2;
@@ -10,2 +10,0 @@
-x
-y
@@ -20,0 +19,3 @@
+a
+b
+c
diff --git a/src/new.js b/src/new.js
new file mode 100644
--- /dev/null
+++ b/src/new.js
@@ -0,0 +1,2 @@
+one
+two
diff --git a/src/gone.js b/src/gone.js
deleted file mode 100644
--- a/src/gone.js
+++ /dev/null
@@ -1,2 +0,0 @@
-x
-y
diff --git a/img.png b/img.png
Binary files a/img.png and b/img.png differ
";
        let files = parse(diff);
        assert_eq!(files.len(), 4);
        assert_eq!(files[0].path, "src/a.js");
        assert_eq!(files[0].change, Change::Modified);
        assert_eq!(
            files[0].lines.iter().copied().collect::<Vec<_>>(),
            vec![3, 10, 11, 19, 20, 21]
        );
        assert_eq!(files[1].change, Change::Added);
        assert_eq!(files[1].lines.len(), 2);
        assert_eq!(files[2].path, "src/gone.js");
        assert_eq!(files[2].change, Change::Deleted);
        assert!(files[3].binary);
        assert_eq!(files[3].path, "img.png");
    }

    #[test]
    fn quoted_paths() {
        assert_eq!(unquote("\"a\\tb.js\""), "a\tb.js");
        assert_eq!(unquote("\"caf\\303\\251.js\""), "café.js");
    }
}
