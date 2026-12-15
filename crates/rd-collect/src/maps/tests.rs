// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

use std::path::{Path, PathBuf};

use super::*;

/// A project folder with `app/route.ts` and `app/page.tsx` scanned.
struct Project {
    _dir: tempfile::TempDir,
    root: PathBuf,
    files: ScannedSet,
}

fn project() -> Project {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let root = PathBuf::from(root.to_string_lossy().trim_start_matches(r"\\?\"));
    std::fs::create_dir_all(root.join("app")).unwrap();
    std::fs::create_dir_all(root.join(".next/server/chunks")).unwrap();
    std::fs::write(root.join("app/route.ts"), "export function POST() {}\n").unwrap();
    std::fs::write(
        root.join("app/page.tsx"),
        "export default function Page() {}\n",
    )
    .unwrap();
    let files = ScannedSet::new(
        [root.join("app/route.ts"), root.join("app/page.tsx")],
        &root.join("app"),
        &root,
    );
    Project {
        _dir: dir,
        root,
        files,
    }
}

fn file_url(p: &Path) -> String {
    url::Url::from_file_path(p).unwrap().to_string()
}

/// An index map with one section per `(sources, mappings)`.
fn index_map(sections: &[(&[&str], &str)], ignore: &[usize]) -> String {
    let secs: Vec<serde_json::Value> = sections
        .iter()
        .enumerate()
        .map(|(i, (sources, mappings))| {
            serde_json::json!({
                "offset": { "line": i, "column": 0 },
                "map": { "version": 3, "sources": sources, "names": [], "mappings": mappings,
                         "ignoreList": if i == 0 { ignore.to_vec() } else { vec![] } }
            })
        })
        .collect();
    serde_json::json!({ "version": 3, "sources": [], "sections": secs }).to_string()
}

fn names(m: &ScriptMap) -> Vec<Option<String>> {
    m.files
        .iter()
        .map(|f| {
            f.as_ref()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        })
        .collect()
}

#[tokio::test]
async fn an_external_index_map_with_relative_sources() {
    let p = project();
    let chunk = p
        .root
        .join(".next/server/chunks/[root-of-the-server]__x._.js");
    std::fs::write(&chunk, "x\n").unwrap();
    std::fs::write(
        p.root
            .join(".next/server/chunks/[root-of-the-server]__x._.js.map"),
        index_map(
            &[
                (
                    &["../../../app/route.ts", "../../../node_modules/x/index.js"],
                    "AAAA",
                ),
                (
                    &["../../../app/Cart.tsx/__nextjs-internal-proxy.mjs"],
                    "AAAA",
                ),
            ],
            &[],
        ),
    )
    .unwrap();
    let mut cache = MapCache::default();
    let m = cache
        .script_map(
            "1",
            &file_url(&chunk),
            "%5Broot-of-the-server%5D__x._.js.map",
            &p.files,
            &Paths::local(),
        )
        .await
        .expect("route.ts is scanned");
    assert_eq!(names(&m), [Some("route.ts".to_string()), None, None]);
    assert!(m.origin.ends_with("__x._.js.map"), "{}", m.origin);
    assert_eq!(m.by_file().len(), 1);
    // The same map file is read once, for any script that points at it.
    let again = cache
        .script_map(
            "2",
            &chunk.display().to_string(),
            "%5Broot-of-the-server%5D__x._.js.map",
            &p.files,
            &Paths::local(),
        )
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&m, &again));
}

#[tokio::test]
async fn file_urls_project_paths_and_ignored_sources() {
    let p = project();
    let route = file_url(&p.root.join("app/route.ts"));
    let page = file_url(&p.root.join("app/page.tsx"));
    let chunk = p.root.join(".next/server/chunks/c.js");
    std::fs::write(&chunk, "x\n").unwrap();
    std::fs::write(
        p.root.join(".next/server/chunks/c.js.map"),
        index_map(
            &[
                (
                    &[route.as_str(), "turbopack:///[project]/app/page.tsx"],
                    "AAAA;ACAA",
                ),
                (
                    &["turbopack:///[turbopack]/runtime.ts", page.as_str()],
                    "AAAA",
                ),
            ],
            &[0],
        ),
    )
    .unwrap();
    let mut cache = MapCache::default();
    let m = cache
        .script_map(
            "1",
            &file_url(&chunk),
            "c.js.map",
            &p.files,
            &Paths::local(),
        )
        .await
        .unwrap();
    // route.ts is in the ignore list; [project] joins the folders from the
    // backend root (app) up to the source folder.
    assert_eq!(
        names(&m),
        [None, Some("page.tsx".into()), None, Some("page.tsx".into())]
    );
    assert_eq!(
        m.by_file(),
        vec![(m.files[1].as_deref().unwrap(), vec![1, 3])]
    );
}

#[tokio::test]
async fn inline_maps_of_hmr_and_eval_scripts() {
    let p = project();
    // Turbopack server HMR: the chunk URL with `?id=` and an inline index map.
    let map = index_map(&[(&["../../../app/route.ts"], "AAAA")], &[]);
    let data = format!(
        "data:application/json;base64,{}",
        rd_srcmap::base64_encode(map.as_bytes())
    );
    let chunk = file_url(&p.root.join(".next/server/chunks/c.js"));
    let mut cache = MapCache::default();
    let m = cache
        .script_map(
            "7",
            &format!("{chunk}?id=%5Bproject%5D/app/route.ts"),
            &data,
            &p.files,
            &Paths::local(),
        )
        .await
        .unwrap();
    assert_eq!(m.origin, "inline");
    assert_eq!(names(&m), [Some("route.ts".to_string())]);
    // next dev --webpack: an eval module with an absolute OS path as source.
    let abs = p.root.join("app/page.tsx").display().to_string();
    let flat =
        serde_json::json!({ "version": 3, "sources": [abs], "names": [], "mappings": "AAAA" });
    let data = format!(
        "data:application/json;charset=utf-8;base64,{}",
        rd_srcmap::base64_encode(flat.to_string().as_bytes())
    );
    let m = cache
        .script_map(
            "8",
            "webpack-internal:///(rsc)/./app/page.tsx",
            &data,
            &p.files,
            &Paths::local(),
        )
        .await
        .unwrap();
    assert_eq!(names(&m), [Some("page.tsx".to_string())]);
    // A map that names no scanned file keeps nothing.
    let other = serde_json::json!({ "version": 3, "sources": ["/elsewhere/x.ts"], "names": [], "mappings": "AAAA" });
    let data = format!(
        "data:application/json;base64,{}",
        rd_srcmap::base64_encode(other.to_string().as_bytes())
    );
    assert!(
        cache
            .script_map(
                "9",
                "webpack-internal:///x",
                &data,
                &p.files,
                &Paths::local()
            )
            .await
            .is_none()
    );
}

#[tokio::test]
async fn container_paths_go_through_the_path_map() {
    let p = project();
    let chunk = p.root.join(".next/server/chunks/c.js");
    std::fs::write(&chunk, "x\n").unwrap();
    std::fs::write(
        p.root.join(".next/server/chunks/c.js.map"),
        index_map(
            &[(&["/app/app/route.ts", "../../../app/page.tsx"], "AAAA;ACAA")],
            &[],
        ),
    )
    .unwrap();
    let host = p.root.clone();
    let to_host = move |c: &str| {
        c.strip_prefix("/app")
            .map(|rest| host.join(rest.trim_start_matches('/')))
    };
    let script = |url: &str| to_host(url.strip_prefix("file://")?);
    let absolute = |s: &str| to_host(s);
    let paths = Paths {
        script: &script,
        absolute: &absolute,
    };
    let mut cache = MapCache::default();
    let m = cache
        .script_map(
            "1",
            "file:///app/.next/server/chunks/c.js",
            "c.js.map",
            &p.files,
            &paths,
        )
        .await
        .unwrap();
    assert_eq!(
        names(&m),
        [Some("route.ts".to_string()), Some("page.tsx".to_string())]
    );
}

#[test]
fn dependencies_and_node_internals_are_never_bundles() {
    assert!(foreign_script("node:internal/main"));
    assert!(foreign_script(
        "file:///p/node_modules/next/dist/server/next.js"
    ));
    assert!(foreign_script(r"C:\p\node_modules\react\index.js"));
    assert!(foreign_script("about://React/Server/C:%5Cx.js?0"));
    assert!(foreign_script(""));
    assert!(!foreign_script(
        "file:///p/.next/server/chunks/ssr/[root-of-the-server]__x._.js"
    ));
    assert!(!foreign_script("webpack-internal:///(rsc)/./app/page.tsx"));
}

/// A long session: the map file is rewritten (an edit under `next dev`).
/// The cache keeps one read per file, a script keeps the map it was built
/// with, and scripts V8 no longer reports are dropped.
#[tokio::test]
async fn a_rewritten_map_file_replaces_the_cached_one() {
    let p = project();
    let chunk = p.root.join(".next/server/chunks/c.js");
    std::fs::write(&chunk, "x\n").unwrap();
    let map_path = p.root.join(".next/server/chunks/c.js.map");
    std::fs::write(
        &map_path,
        index_map(&[(&["../../../app/route.ts"], "AAAA")], &[]),
    )
    .unwrap();
    let mut cache = MapCache::default();
    let url = file_url(&chunk);
    let first = cache
        .script_map("1", &url, "c.js.map", &p.files, &Paths::local())
        .await
        .unwrap();
    // Unchanged: the same map for another script.
    let same = cache
        .script_map("2", &url, "c.js.map", &p.files, &Paths::local())
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&first, &same));
    // Rewritten (another length, so another stamp even within one mtime tick).
    std::fs::write(
        &map_path,
        index_map(
            &[(
                &["../../../app/route.ts", "../../../app/page.tsx"],
                "AAAA;ACAA",
            )],
            &[],
        ),
    )
    .unwrap();
    let second = cache
        .script_map("3", &url, "c.js.map", &p.files, &Paths::local())
        .await
        .unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    assert_eq!(first.key, second.key);
    assert_ne!(first.stamp, second.stamp);
    assert_eq!(
        names(&second),
        [Some("route.ts".into()), Some("page.tsx".into())]
    );
    assert_eq!(cache.held(), (1, 3));
    // Script 1 still has the map it ran with.
    let again = cache
        .script_map("1", &url, "c.js.map", &p.files, &Paths::local())
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    cache.retain_scripts(&HashSet::from(["3".to_string()]));
    assert_eq!(cache.held(), (1, 1));
}

/// Equal inline maps get the same key and stamp (a remap built for one
/// worker's script serves the other's); another text, another stamp.
#[tokio::test]
async fn inline_maps_are_keyed_by_script_url_and_text() {
    let p = project();
    let data = |sources: &[&str]| {
        let m = serde_json::json!({ "version": 3, "sources": sources, "names": [], "mappings": "AAAA" });
        format!(
            "data:application/json;base64,{}",
            rd_srcmap::base64_encode(m.to_string().as_bytes())
        )
    };
    let route = p.root.join("app/route.ts").display().to_string();
    let page = p.root.join("app/page.tsx").display().to_string();
    let url = "webpack-internal:///(rsc)/./app/route.ts";
    let mut a = MapCache::default();
    let mut b = MapCache::default();
    let ma = a
        .script_map("1", url, &data(&[&route]), &p.files, &Paths::local())
        .await
        .unwrap();
    let mb = b
        .script_map("9", url, &data(&[&route]), &p.files, &Paths::local())
        .await
        .unwrap();
    assert_eq!((&ma.key, ma.stamp), (&mb.key, mb.stamp));
    assert_eq!(ma.key, format!("inline:{url}"));
    let mc = a
        .script_map("2", url, &data(&[&route, &page]), &p.files, &Paths::local())
        .await
        .unwrap();
    assert_eq!(ma.key, mc.key);
    assert_ne!(ma.stamp, mc.stamp);
}
