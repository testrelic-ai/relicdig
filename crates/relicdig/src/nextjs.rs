// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Next.js: which files belong to which tier.
//!
//! - Server-only files are no part of the frontend: `'use server'` files,
//!   files that import `server-only`, App Router special files without
//!   `'use client'` (`page`, `layout`, `route`, …) and metadata files
//!   written in code (`sitemap`, `robots`, `manifest`, `icon`,
//!   `opengraph-image`, …), `pages/api/**`, `pages/_document`,
//!   `middleware`, `proxy` and `instrumentation`, and `next.config.*`.
//! - `'use client'` files are no part of a backend that is the frontend's
//!   dev server (`frontend.proxy.backend`): their browser code is the
//!   frontend's, and their server-side render is not counted.
//! - Everything else is in both tiers; the backend's copy gets scoped IDs.
//!   That includes Server Components that are not special files (a
//!   component without a directive that only `page.tsx` imports): their
//!   frontend copy can never run. Telling them apart from shared modules
//!   needs the import graph, which is not read.
//!
//! Path rules apply inside the Next.js folder only (where `next.config.*`
//! is): App Router files under its `app/` or `src/app/`, `pages/api/**`
//! and `_document` under its `pages/` or `src/pages/`, and `middleware`,
//! `proxy` and `instrumentation` in the folder itself or its `src/`.
//!
//! [`next_runs`] finds the `next` calls behind a start command, for doctor.

use std::path::{Path, PathBuf};

use rd_scan::ScannedFile;

/// App Router files that are Server Components (or route handlers) unless
/// they say `'use client'`.
const APP_SPECIAL: &[&str] = &[
    "page",
    "layout",
    "template",
    "default",
    "not-found",
    "global-not-found",
    "loading",
    "route",
    "forbidden",
    "unauthorized",
];

/// App Router metadata files written in code, which run on the server only,
/// in any folder under `app/`. The image ones may end in a digit (`icon1`).
const APP_METADATA: &[&str] = &["sitemap"];
const APP_METADATA_IMAGES: &[&str] = &["icon", "apple-icon", "opengraph-image", "twitter-image"];

/// Metadata files that count only in `app/` itself.
const APP_ROOT_METADATA: &[&str] = &["robots", "manifest"];

/// Files at the project root (or in `src/`) that run on the server only.
const ROOT_SERVER: &[&str] = &["middleware", "proxy", "instrumentation"];

fn stem_and_ext(name: &str) -> (&str, &str) {
    name.rsplit_once('.').unwrap_or((name, ""))
}

/// An App Router metadata file: `sitemap`, `icon1`, `robots` in `app/`, ….
fn app_metadata(stem: &str, in_app_root: bool) -> bool {
    let image = |s: &str| {
        let s = s.strip_suffix(|c: char| c.is_ascii_digit()).unwrap_or(s);
        APP_METADATA_IMAGES.contains(&s)
    };
    APP_METADATA.contains(&stem)
        || image(stem)
        || (in_app_root && APP_ROOT_METADATA.contains(&stem))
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
    if (dir == "pages" || dir == "src/pages") && stem == "_document" {
        return true;
    }
    let in_app = rel.starts_with("app/") || rel.starts_with("src/app/");
    let in_app_root = dir == "app" || dir == "src/app";
    in_app && !d.use_client && (APP_SPECIAL.contains(&stem) || app_metadata(stem, in_app_root))
}

/// True for a file whose code a linked backend does not report.
pub fn client_only(f: &ScannedFile) -> bool {
    f.directives.use_client
}

/// What a `next` call does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextCommand {
    /// `next dev`, or `next` with no command.
    Dev,
    Start,
    Build,
}

/// One `next` call behind a start command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextRun {
    pub command: NextCommand,
    /// The folder it runs in, where Next.js reads `next.config.*`.
    pub dir: PathBuf,
    /// `--webpack` (Next.js 16 uses Turbopack otherwise).
    pub webpack: bool,
}

/// The `next` calls a start command makes when it runs in `dir`.
///
/// - `npm run x`, `npm start`, `pnpm x`, `pnpm run x`, `yarn x`,
///   `yarn run x` and `bun run x` run the script `x` of the nearest
///   `package.json`, with the arguments after `--` (pnpm, yarn and bun: after
///   the name). Scripts are read one level deep.
/// - `npx next …`, `pnpm exec next …`, `yarn next …`, `node …/next/dist/bin/next …`
///   and a bare `next` (which is `next dev`) are `next` calls.
/// - Commands chained with `&&`, `||` or `;` are each looked at, and `cd`
///   changes the folder for the ones after it.
pub fn next_runs(command: &str, dir: &Path) -> Vec<NextRun> {
    let mut out = Vec::new();
    walk(command, dir, 1, &mut out);
    out
}

fn walk(command: &str, dir: &Path, depth: u32, out: &mut Vec<NextRun>) {
    let mut cwd = dir.to_path_buf();
    for part in split_chain(command) {
        let words = skip_env(shell_words(&part));
        let Some(first) = words.first() else { continue };
        match program(first).as_str() {
            "cd" => {
                // `cd /d C:\x` on Windows.
                if let Some(d) = words[1..].iter().find(|w| !w.eq_ignore_ascii_case("/d")) {
                    cwd = rd_config::normalize(&cwd.join(d));
                }
            }
            "npm" | "pnpm" | "yarn" | "bun" => match package_manager(&words, &mut cwd) {
                Pm::Script(name, extra) if depth > 0 => {
                    let Some(pkg) = package_dir(&cwd) else {
                        continue;
                    };
                    if let Some(script) = package_script(&pkg, &name) {
                        let text = if extra.is_empty() {
                            script
                        } else {
                            format!("{script} {}", extra.join(" "))
                        };
                        walk(&text, &pkg, depth - 1, out);
                    }
                }
                Pm::Exec(rest) => out.extend(next_call(&rest, &cwd)),
                _ => {}
            },
            "npx" | "pnpx" | "bunx" => out.extend(next_call(&skip_npx_options(&words[1..]), &cwd)),
            _ => out.extend(next_call(&words, &cwd)),
        }
    }
}

/// `next …` (or `node …/next/dist/bin/next …`) as a call; None for other
/// programs and for `next` commands that start no server or build.
fn next_call(words: &[String], cwd: &Path) -> Option<NextRun> {
    let mut words = words;
    if words.first().is_some_and(|w| program(w) == "node") {
        let i = words.iter().skip(1).position(|w| !w.starts_with('-'))? + 1;
        words = &words[i..];
    }
    if program(words.first()?) != "next" {
        return None;
    }
    let args = &words[1..];
    let command = match args.first().map(String::as_str) {
        Some("dev") => NextCommand::Dev,
        Some("start") => NextCommand::Start,
        Some("build") => NextCommand::Build,
        Some(
            "export"
            | "info"
            | "lint"
            | "telemetry"
            | "typegen"
            | "upgrade"
            | "help"
            | "experimental-test"
            | "experimental-analyze",
        ) => return None,
        // `next`, `next -p 3000`, `next ./app`: the default command is dev.
        _ => NextCommand::Dev,
    };
    Some(NextRun {
        command,
        dir: cwd.to_path_buf(),
        webpack: args.iter().any(|a| a == "--webpack"),
    })
}

/// What a package manager call runs.
enum Pm {
    /// A `package.json` script, with extra arguments.
    Script(String, Vec<String>),
    /// A program (a package's binary).
    Exec(Vec<String>),
    Other,
}

/// npm, pnpm, yarn or bun with their arguments. Folder options (`--prefix`,
/// `-C`, `--dir`, `--cwd`) change `cwd`.
fn package_manager(words: &[String], cwd: &mut PathBuf) -> Pm {
    let pm = program(&words[0]);
    let mut i = 1;
    while let Some(w) = words.get(i).filter(|w| w.starts_with('-')) {
        let (flag, inline) = match w.split_once('=') {
            Some((f, v)) => (f, Some(v.to_string())),
            None => (w.as_str(), None),
        };
        let folder = matches!(
            (pm.as_str(), flag),
            ("npm", "--prefix" | "-C") | ("pnpm", "-C" | "--dir") | ("yarn" | "bun", "--cwd")
        );
        let takes_value = folder
            || matches!(
                (pm.as_str(), flag),
                ("npm", "-w" | "--workspace") | ("pnpm", "-F" | "--filter")
            );
        let value = match inline {
            Some(v) => Some(v),
            None if takes_value => {
                i += 1;
                words.get(i).cloned()
            }
            None => None,
        };
        if folder {
            if let Some(v) = value {
                *cwd = rd_config::normalize(&cwd.join(v));
            }
        }
        i += 1;
    }
    let Some(sub) = words.get(i).map(String::as_str) else {
        return Pm::Other;
    };
    let rest = &words[i + 1..];
    // Arguments after `--` (npm passes only those to a script).
    let after_dashes = |r: &[String]| -> Vec<String> {
        r.iter()
            .position(|w| w == "--")
            .map(|p| r[p + 1..].to_vec())
            .unwrap_or_default()
    };
    let without_dashes =
        |r: &[String]| -> Vec<String> { r.iter().filter(|w| *w != "--").cloned().collect() };
    let named = |r: &[String], npm: bool| -> Pm {
        let Some(p) = r.iter().position(|w| !w.starts_with('-')) else {
            return Pm::Other;
        };
        let extra = if npm {
            after_dashes(&r[p + 1..])
        } else {
            without_dashes(&r[p + 1..])
        };
        Pm::Script(r[p].clone(), extra)
    };
    let has_script = |name: &str| {
        package_dir(cwd)
            .and_then(|d| package_script(&d, name))
            .is_some()
    };
    match (pm.as_str(), sub) {
        ("npm", "run" | "run-script" | "rum" | "urn") => named(rest, true),
        ("npm", "start") => Pm::Script("start".into(), after_dashes(rest)),
        ("npm", "exec" | "x") => {
            let r = after_dashes(rest);
            Pm::Exec(if r.is_empty() { rest.to_vec() } else { r })
        }
        ("npm", _) => Pm::Other,
        (_, "run" | "run-script") => match named(rest, false) {
            // A package's binary when no script has the name.
            Pm::Script(name, extra) if !has_script(&name) => {
                Pm::Exec(std::iter::once(name).chain(extra).collect())
            }
            other => other,
        },
        (_, "start") => Pm::Script("start".into(), without_dashes(rest)),
        (_, "exec" | "dlx" | "x") => Pm::Exec(without_dashes(rest)),
        (_, name) if has_script(name) => Pm::Script(name.to_string(), without_dashes(rest)),
        // pnpm and yarn run a package's binary by name too.
        ("pnpm" | "yarn", _) => Pm::Exec(without_dashes(&words[i..])),
        _ => Pm::Other,
    }
}

/// npx's own options before the program.
fn skip_npx_options(words: &[String]) -> Vec<String> {
    let mut i = 0;
    while let Some(w) = words.get(i).filter(|w| w.starts_with('-')) {
        if matches!(w.as_str(), "-p" | "--package") {
            i += 1;
        }
        i += 1;
    }
    words[i.min(words.len())..].to_vec()
}

/// The nearest folder, from `dir` up, with a `package.json`.
fn package_dir(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|d| d.join("package.json").is_file())
        .map(Path::to_path_buf)
}

/// Script `name` of `dir/package.json`.
fn package_script(dir: &Path, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    json["scripts"][name].as_str().map(str::to_string)
}

/// A program's name without its folder, Windows extension or npx version
/// (`next@16`).
fn program(word: &str) -> String {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let base = match base.split_once('@') {
        Some((name, _)) if !name.is_empty() => name,
        _ => base,
    };
    let lower = base.to_ascii_lowercase();
    for ext in [".cmd", ".exe", ".ps1", ".bat"] {
        if let Some(s) = lower.strip_suffix(ext) {
            return s.to_string();
        }
    }
    lower
}

/// Leading `VAR=value` words, and `cross-env` / `env` with theirs.
fn skip_env(words: Vec<String>) -> Vec<String> {
    let assignment = |w: &str| {
        w.split_once('=').is_some_and(|(k, _)| {
            !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    };
    let mut i = 0;
    while let Some(w) = words.get(i) {
        if assignment(w) || matches!(program(w).as_str(), "cross-env" | "cross-env-shell" | "env") {
            i += 1;
        } else {
            break;
        }
    }
    words[i..].to_vec()
}

/// Commands separated by `&&`, `||` or `;` outside quotes.
fn split_chain(command: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut quote = None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => {
                quote = None;
                cur.push(c);
            }
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                cur.push(c);
            }
            (None, '&' | '|') if chars.peek() == Some(&c) => {
                chars.next();
                parts.push(std::mem::take(&mut cur));
            }
            (None, ';') => parts.push(std::mem::take(&mut cur)),
            (None, c) => cur.push(c),
        }
    }
    parts.push(cur);
    parts.retain(|p| !p.trim().is_empty());
    parts
}

/// Words of one command, with `'…'` and `"…"` quoting (no escapes, so
/// Windows paths keep their backslashes).
fn shell_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut quote = None;
    for c in command.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                in_word = true;
            }
            (None, c) if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            (None, c) => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    words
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
            ("app/global-not-found.tsx", plain, true),
            // Metadata files written in code run on the server only.
            ("app/sitemap.ts", plain, true),
            ("app/blog/sitemap.ts", plain, true),
            ("app/robots.ts", plain, true),
            ("src/app/manifest.ts", plain, true),
            ("app/icon.tsx", plain, true),
            ("app/icon1.tsx", plain, true),
            ("app/shop/opengraph-image.tsx", plain, true),
            ("app/twitter-image2.tsx", plain, true),
            ("src/app/apple-icon.tsx", plain, true),
            // robots and manifest only in app/ itself; other names stay.
            ("app/blog/robots.ts", plain, false),
            ("app/shop/manifest.ts", plain, false),
            ("app/icon12.tsx", plain, false),
            ("app/Icon.tsx", plain, false),
            ("app/icons.tsx", plain, false),
            ("components/sitemap.ts", plain, false),
            // The Pages Router's document renders on the server only.
            ("pages/_document.tsx", plain, true),
            ("src/pages/_document.js", plain, true),
            ("pages/_app.tsx", plain, false),
            ("pages/blog/_document.tsx", plain, false),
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

    /// A folder with a package.json whose scripts are `scripts`.
    fn package(dir: &Path, scripts: serde_json::Value) {
        std::fs::create_dir_all(dir).unwrap();
        let json = serde_json::json!({ "name": "app", "scripts": scripts });
        std::fs::write(dir.join("package.json"), json.to_string()).unwrap();
    }

    fn commands(runs: &[NextRun]) -> Vec<NextCommand> {
        runs.iter().map(|r| r.command).collect()
    }

    #[test]
    fn next_calls_behind_start_commands() {
        use NextCommand::{Build, Dev, Start};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        package(
            dir,
            serde_json::json!({
                "dev": "next dev",
                "dev:wp": "next dev --webpack",
                "start": "next start",
                "build": "next build --webpack",
                "prod": "npm run build && npm start",
                "serve": "node server.js",
                "lint": "next lint",
                "bare": "cross-env NODE_ENV=development next -p 4000",
            }),
        );
        let cases: &[(&str, &[NextCommand])] = &[
            // The critic's case: an npm script with extra arguments.
            ("npm run dev -- --port ${PORT}", &[Dev]),
            ("npm start", &[Start]),
            ("npm start -- -p ${PORT}", &[Start]),
            ("npm run-script dev", &[Dev]),
            ("npm --prefix . run dev", &[Dev]),
            ("pnpm dev", &[Dev]),
            ("pnpm run dev --port 3000", &[Dev]),
            ("pnpm start", &[Start]),
            ("pnpm next dev", &[Dev]),
            ("pnpm exec next start", &[Start]),
            ("yarn dev", &[Dev]),
            ("yarn run start", &[Start]),
            ("yarn next build", &[Build]),
            ("bun run dev", &[Dev]),
            ("bun run start", &[Start]),
            ("npx next dev --port ${PORT}", &[Dev]),
            ("npx --yes next@16.5.1 start", &[Start]),
            ("next", &[Dev]),
            ("next -p 3000", &[Dev]),
            ("next dev", &[Dev]),
            ("next start", &[Start]),
            ("node node_modules/next/dist/bin/next start", &[Start]),
            ("node_modules\\.bin\\next.cmd dev", &[Dev]),
            ("PORT=3000 next dev", &[Dev]),
            ("npm run bare", &[Dev]),
            ("next build && next start", &[Build, Start]),
            ("npm run build && npm start", &[Build, Start]),
            // Scripts are read one level deep.
            ("npm run prod", &[]),
            ("npm run serve", &[]),
            ("npm run lint", &[]),
            ("npm run missing", &[]),
            ("node server.js", &[]),
            ("npm install && npm run dev", &[Dev]),
            ("uvicorn app:app", &[]),
        ];
        for (cmd, want) in cases {
            assert_eq!(&commands(&next_runs(cmd, dir)), want, "{cmd}");
        }
        let runs = next_runs("npm run dev:wp", dir);
        assert!(runs[0].webpack);
        assert_eq!(next_runs("npm run build", dir)[0].command, Build);
        assert!(next_runs("npm run build", dir)[0].webpack);
        assert!(!next_runs("npm run dev", dir)[0].webpack);
        assert!(next_runs("npm run dev -- --webpack", dir)[0].webpack);
        assert_eq!(next_runs("npm run dev", dir)[0].dir, dir);
    }

    #[test]
    fn scripts_come_from_the_nearest_package_and_cd_moves() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        package(root, serde_json::json!({ "dev": "cd web && npm run dev" }));
        let web = root.join("web");
        package(&web, serde_json::json!({ "dev": "next dev" }));
        std::fs::create_dir_all(web.join("src")).unwrap();
        // npm walks up to the package folder and runs the script there.
        let runs = next_runs("npm run dev", &web.join("src"));
        assert_eq!(commands(&runs), [NextCommand::Dev]);
        assert_eq!(runs[0].dir, web);
        // `cd` changes the folder; the root script is one level already.
        assert!(next_runs("npm run dev", root).is_empty());
        let runs = next_runs("cd web && npx next start", root);
        assert_eq!(commands(&runs), [NextCommand::Start]);
        assert_eq!(runs[0].dir, web);
        let runs = next_runs("pnpm -C web dev", root);
        assert_eq!(commands(&runs), [NextCommand::Dev]);
        assert_eq!(runs[0].dir, web);
        let runs = next_runs("yarn --cwd web run dev", root);
        assert_eq!(runs[0].dir, web);
    }

    #[test]
    fn command_words_and_chains() {
        assert_eq!(
            split_chain("a && b || c ; 'd && e'"),
            ["a ", " b ", " c ", " 'd && e'"]
        );
        assert_eq!(
            shell_words(r#"node "C:\a b\next" 'x y'"#),
            ["node", r"C:\a b\next", "x y"]
        );
        assert_eq!(program("next@16.5.1"), "next");
        assert_eq!(program(r"C:\p\node_modules\.bin\NEXT.CMD"), "next");
        assert_eq!(program("next.exe"), "next");
        assert_eq!(program("nextjs"), "nextjs");
    }
}
