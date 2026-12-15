// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Stable identifiers.
//!
//! IDs leave line numbers out on purpose, so adding a line above a function or
//! moving a test does not change its ID.

use sha2::{Digest, Sha256};

use crate::BlockKind;

/// Lower-case hex SHA-256 of `data`.
pub fn sha256_hex(data: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(data.as_ref()))
}

/// The first 12 hex characters of the SHA-256 of `input`.
pub fn sha12(input: &str) -> String {
    let mut s = sha256_hex(input.as_bytes());
    s.truncate(12);
    s
}

/// `b_` + sha12(`source/path|kind|qualified_name|ordinal`).
pub fn block_id(
    source: &str,
    path: &str,
    kind: BlockKind,
    qualified_name: &str,
    ordinal: u32,
) -> String {
    block_id_scoped(source, path, kind, qualified_name, ordinal, None)
}

/// `f_` + sha12(`source/path`).
pub fn file_id(source: &str, path: &str) -> String {
    file_id_scoped(source, path, None)
}

/// The file part of a scoped ID: `source/path`, plus `#scope` when the file
/// is a second copy of one that another role already reports.
fn scoped_path(source: &str, path: &str, scope: Option<&str>) -> String {
    match scope {
        Some(s) => format!("{source}/{path}#{s}"),
        None => format!("{source}/{path}"),
    }
}

/// [`file_id`] for a file that more than one role reports (a Next.js module
/// in the frontend and in the server backend). `scope` (e.g.
/// `backend:next`) goes into the hash; `None` gives [`file_id`] exactly.
pub fn file_id_scoped(source: &str, path: &str, scope: Option<&str>) -> String {
    format!("f_{}", sha12(&scoped_path(source, path, scope)))
}

/// [`block_id`] in a scope, as for [`file_id_scoped`]; `None` gives
/// [`block_id`] exactly.
pub fn block_id_scoped(
    source: &str,
    path: &str,
    kind: BlockKind,
    qualified_name: &str,
    ordinal: u32,
    scope: Option<&str>,
) -> String {
    format!(
        "b_{}",
        sha12(&format!(
            "{}|{}|{qualified_name}|{ordinal}",
            scoped_path(source, path, scope),
            kind.as_str()
        ))
    )
}

/// `t_` + sha12(`project|file|full_title`).
pub fn test_id(project: &str, file: &str, full_title: &str) -> String {
    format!("t_{}", sha12(&format!("{project}|{file}|{full_title}")))
}

/// UTC timestamp plus 6 random hex characters, e.g. `20261213T163212Z-a41f09`.
pub fn new_run_id(now: time::OffsetDateTime) -> String {
    let now = now.to_offset(time::UtcOffset::UTC);
    let rand = uuid::Uuid::new_v4().simple().to_string();
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z-{}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
        &rand[..6]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_have_the_documented_shape() {
        let b = block_id("web", "src/app.js", BlockKind::Function, "handlePay", 0);
        assert!(b.starts_with("b_") && b.len() == 14, "{b}");
        assert_eq!(
            b,
            block_id("web", "src/app.js", BlockKind::Function, "handlePay", 0)
        );
        assert_ne!(
            b,
            block_id("web", "src/app.js", BlockKind::Function, "handlePay", 1)
        );
        let t = test_id(
            "chromium",
            "checkout.spec.js",
            "checkout › guest pays with card",
        );
        assert!(t.starts_with("t_") && t.len() == 14);
        assert_eq!(file_id("web", "src/app.js").len(), 14);
    }

    #[test]
    fn no_scope_gives_the_plain_ids() {
        // Pinned values: IDs in existing results and goldens must never move.
        assert_eq!(
            file_id("web", "src/app.js"),
            "f_".to_string() + &sha12("web/src/app.js")
        );
        assert_eq!(
            block_id("web", "src/app.js", BlockKind::Function, "handlePay", 0),
            "b_".to_string() + &sha12("web/src/app.js|function|handlePay|0")
        );
        assert_eq!(
            file_id_scoped("web", "src/app.js", None),
            file_id("web", "src/app.js")
        );
        assert_eq!(
            block_id_scoped("web", "app/x.ts", BlockKind::Branch, "f/if (a)", 2, None),
            block_id("web", "app/x.ts", BlockKind::Branch, "f/if (a)", 2)
        );
    }

    #[test]
    fn a_scope_gives_other_ids() {
        let plain = block_id("web", "app/x.ts", BlockKind::Function, "f", 0);
        let scoped = block_id_scoped(
            "web",
            "app/x.ts",
            BlockKind::Function,
            "f",
            0,
            Some("backend:next"),
        );
        assert_ne!(plain, scoped);
        assert_eq!(
            scoped,
            "b_".to_string() + &sha12("web/app/x.ts#backend:next|function|f|0")
        );
        assert_eq!(
            file_id_scoped("web", "app/x.ts", Some("backend:next")),
            "f_".to_string() + &sha12("web/app/x.ts#backend:next")
        );
    }

    #[test]
    fn sha12_is_a_prefix_of_sha256() {
        assert_eq!(sha12("abc"), "ba7816bf8f01");
    }

    #[test]
    fn run_id_format() {
        let t = time::macros::datetime!(2026-12-13 16:32:12 UTC);
        let id = new_run_id(t);
        assert!(id.starts_with("20261213T163212Z-"), "{id}");
        assert_eq!(id.len(), "20261213T163212Z-a41f09".len());
    }
}
