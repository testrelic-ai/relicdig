// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Next.js: which files belong to which tier.
//!
//! - Server-only files are no part of the frontend: `'use server'` files,
//!   files that import `server-only`, App Router special files without
//!   `'use client'` (`page`, `layout`, `route`, …), `pages/api/**`,
//!   `middleware`, `proxy` and `instrumentation`, and `next.config.*`.
//! - `'use client'` files are no part of a backend that is the frontend's
//!   dev server (`frontend.proxy.backend`): their browser code is the
//!   frontend's, and their server-side render is not counted.
//! - Everything else (shared modules) is in both tiers; the backend's copy
//!   gets scoped IDs.
//!
//! Path rules apply inside the Next.js folder only (where `next.config.*`
//! is): App Router files under its `app/` or `src/app/`, `pages/api/**`
//! under its `pages/` or `src/pages/`, and `middleware`, `proxy` and
//! `instrumentation` in the folder itself or its `src/`.

use rd_scan::ScannedFile;

/// App Router files that are Server Components (or route handlers) unless
/// they say `'use client'`.
const APP_SPECIAL: &[&str] = &[
    "page",
    "layout",
    "template",
    "default",
    "not-found",
    "loading",
    "route",
    "forbidden",
    "unauthorized",
];

/// Files at the project root (or in `src/`) that run on the server only.
const ROOT_SERVER: &[&str] = &["middleware", "proxy", "instrumentation"];

fn stem_and_ext(name: &str) -> (&str, &str) {
    name.rsplit_once('.').unwrap_or((name, ""))
}

/// True for a file that runs only on the server. `rel` is the file's path
/// from the Next.js project folder (the folder of `next.config.*`),
/// `/`-separated; None when the file is outside that folder, where only
/// the directives count.
pub fn server_only(f: &ScannedFile, rel: Option<&str>) -> bool {
    let d = f.directives;
    if d.use_server || d.server_only {
        return true;
    }
    let Some(rel) = rel else { return false };
    let rel = rel.trim_start_matches("./");
    let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    if name.starts_with("next.config.") {
        return true;
    }
    let (stem, ext) = stem_and_ext(name);
    let js = matches!(ext, "js" | "jsx" | "ts" | "tsx" | "mjs" | "mts");
    if !js {
        return false;
    }
    if (dir.is_empty() || dir == "src") && ROOT_SERVER.contains(&stem) {
        return true;
    }
    if rel.starts_with("pages/api/") || rel.starts_with("src/pages/api/") {
        return true;
    }
    let in_app = rel.starts_with("app/") || rel.starts_with("src/app/");
    in_app && APP_SPECIAL.contains(&stem) && !d.use_client
}

/// True for a file whose code a linked backend does not report.
pub fn client_only(f: &ScannedFile) -> bool {
    f.directives.use_client
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_scan::{Lang, scan_source};

    fn file(path: &str, text: &str) -> ScannedFile {
        let lang = Lang::from_path(std::path::Path::new(path)).unwrap();
        scan_source("web", path, lang, text).unwrap()
    }

    #[test]
    fn server_only_files_leave_the_frontend() {
        let plain = "export default function X() { return 1; }\n";
        let client = "'use client';\nexport default function X() { return 1; }\n";
        let cases = [
            ("app/page.tsx", plain, true),
            ("app/page.tsx", client, false),
            ("app/shop/layout.tsx", plain, true),
            ("src/app/api/coupon/route.ts", plain, true),
            ("app/not-found.tsx", plain, true),
            ("app/Cart.tsx", client, false),
            ("app/shared.ts", plain, false),
            (
                "app/actions.ts",
                "'use server';\nexport async function a() {}\n",
                true,
            ),
            (
                "lib/db.ts",
                "import 'server-only';\nexport function q() {}\n",
                true,
            ),
            ("pages/api/hello.ts", plain, true),
            ("pages/index.tsx", plain, false),
            ("middleware.ts", plain, true),
            ("src/proxy.ts", plain, true),
            ("lib/proxy.ts", plain, false),
            ("instrumentation.ts", plain, true),
            ("next.config.ts", "export default {};\n", true),
            ("components/page.tsx", plain, false),
            // Special names count only in the Next.js folder's own app/,
            // pages/ and root (or src/).
            ("web/src/app/layout.tsx", plain, false),
            ("components/app/page.tsx", plain, false),
            ("src/components/app/route.ts", plain, false),
            ("lib/pages/api/x.ts", plain, false),
            ("lib/middleware.ts", plain, false),
            ("src/lib/instrumentation.ts", plain, false),
        ];
        for (path, text, want) in cases {
            assert_eq!(server_only(&file(path, text), Some(path)), want, "{path}");
        }
        assert!(client_only(&file("app/Cart.tsx", client)));
        assert!(!client_only(&file("app/shared.ts", plain)));
        // Outside the Next.js folder only the directives count.
        assert!(!server_only(&file("app/page.tsx", plain), None));
        assert!(server_only(
            &file("app/a.ts", "'use server';\nexport async function a() {}\n"),
            None
        ));
    }
}
