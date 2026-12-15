// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! CLI tests that need no Node, Python or browser.

use std::path::PathBuf;

use assert_cmd::Command;
use predicates::prelude::*;

fn bin() -> Command {
    let mut c = Command::cargo_bin("relicdig").unwrap();
    c.env_remove("RELICDIG_CONFIG").env("NO_COLOR", "1");
    c
}

fn example(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name)
}

#[test]
fn about_prints_the_gpl_notice() {
    bin()
        .arg("about")
        .assert()
        .success()
        .stdout(predicate::str::contains("GPL-3.0-or-later"))
        .stdout(predicate::str::contains("ABSOLUTELY NO WARRANTY"))
        .stdout(predicate::str::contains(
            "https://github.com/testrelic-ai/relicdig",
        ));
}

#[test]
fn long_version_carries_the_legal_notice() {
    bin()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains("GPL-3.0-or-later"))
        .stdout(predicate::str::contains("NO WARRANTY"));
}

#[test]
fn scan_counts_the_shop_node_example() {
    // M1 acceptance: 10 frontend blocks, 19 backend blocks, 5 tests.
    let tmp = tempfile::tempdir().unwrap();
    let out = bin()
        .current_dir(example("shop-node"))
        .args(["scan", "--json", "--run-dir"])
        .arg(tmp.path())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(out).unwrap();
    let done = text
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|v| v["event"] == "scan_done")
        .expect("scan_done event");
    assert_eq!(done["frontend"]["blocks"], 10);
    assert_eq!(done["backend"]["blocks"], 19);
    assert_eq!(done["tests"].as_array().unwrap().len(), 5);
}

/// A Next.js app: server-only files leave the frontend, `'use client'`
/// files leave the backend that is its dev server, and a shared module is in
/// both tiers, the backend's copy with scoped IDs.
#[test]
fn scan_puts_next_js_files_in_their_tiers() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let write = |rel: &str, text: &str| {
        let p = d.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write("next.config.ts", "export default {};\n");
    write(
        "app/page.tsx",
        "export default function Page() {\n  return null;\n}\n",
    );
    write(
        "app/api/coupon/route.ts",
        "export async function POST() {\n  return 1;\n}\n",
    );
    write(
        "app/actions.ts",
        "'use server';\nexport async function redeem(code: string) {\n  if (code) {\n    return 1;\n  }\n  return 0;\n}\n",
    );
    write(
        "app/Cart.tsx",
        "'use client';\nexport default function Cart() {\n  return null;\n}\n",
    );
    write(
        "app/shared.ts",
        "export function norm(code: string) {\n  return code.trim();\n}\n",
    );
    write("tests/a.spec.js", "test('a', async () => {});\n");
    write(
        "relicdig.yaml",
        "version: 1\nproject: next-tiers\nfrontend: { root: app, mode: proxy, proxy: { backend: next } }\nbackend:\n  - name: next\n    root: app\n    runtime: node\n    start: npx next dev --port ${PORT}\ne2e: { root: tests }\n",
    );
    let run_dir = d.join(".relicdig");
    let out = bin()
        .current_dir(d)
        .args(["scan", "--json", "--run-dir"])
        .arg(&run_dir)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(out).unwrap();
    let done = text
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|v| v["event"] == "scan_done")
        .expect("scan_done event");
    let files: Vec<(String, String, Option<String>, String)> = done["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["tier"].as_str().unwrap().to_string(),
                f["path"].as_str().unwrap().to_string(),
                f["scope"].as_str().map(String::from),
                f["id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let tiers: Vec<(&str, &str, Option<&str>)> = files
        .iter()
        .map(|(t, p, s, _)| (t.as_str(), p.as_str(), s.as_deref()))
        .collect();
    assert_eq!(
        tiers,
        [
            ("frontend", "app/Cart.tsx", None),
            ("frontend", "app/shared.ts", None),
            ("backend", "app/actions.ts", None),
            ("backend", "app/api/coupon/route.ts", None),
            ("backend", "app/page.tsx", None),
            ("backend", "app/shared.ts", Some("backend:next")),
        ]
    );
    // The frontend copy keeps the plain ID.
    let plain = &files[1].3;
    let scoped = &files[5].3;
    assert_ne!(plain, scoped);
    // A plain scan of the same file (no Next.js, no backend) gives the plain ID.
    write(
        "relicdig.yaml",
        "version: 1\nproject: next-tiers\nfrontend: { root: app, framework: none, mode: proxy, proxy: { upstream: \"http://127.0.0.1:1\" } }\ne2e: { root: tests }\n",
    );
    let out = bin()
        .current_dir(d)
        .args(["scan", "--json", "--run-dir"])
        .arg(&run_dir)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains(plain.as_str()));
    assert!(!text.contains(scoped.as_str()));
    // The scan line names the rules that applied.
    write(
        "relicdig.yaml",
        "version: 1\nproject: next-tiers\nfrontend: { root: app, mode: proxy, proxy: { backend: next } }\nbackend:\n  - name: next\n    root: app\n    runtime: node\n    start: npx next dev --port ${PORT}\ne2e: { root: tests }\n",
    );
    bin()
        .current_dir(d)
        .args(["scan", "--run-dir"])
        .arg(&run_dir)
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Next.js: 3 server-only files left out of the frontend",
        ))
        .stdout(predicate::str::contains(
            "Next.js: 1 'use client' file left out of backend `next`",
        ))
        .stdout(predicate::str::contains(
            "backend `next`: 1 file also in an earlier tier, counted apart with its own IDs",
        ));
}

/// `framework: auto` looks for next.config only up to the frontend's own
/// package: a Vite frontend in `web/src` next to a repository-root
/// next.config.js keeps every file, `app/layout.tsx` and `'use server'`
/// files included.
#[test]
fn a_next_config_above_the_frontend_s_package_is_not_its_own() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let write = |rel: &str, text: &str| {
        let p = d.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write("next.config.js", "module.exports = {};\n");
    write("package.json", "{}\n");
    write(
        "web/package.json",
        "{ \"scripts\": { \"dev\": \"vite\" } }\n",
    );
    write(
        "web/src/app/layout.tsx",
        "export default function Layout() {\n  return null;\n}\n",
    );
    write(
        "web/src/app/page.tsx",
        "export default function Page() {\n  return null;\n}\n",
    );
    write(
        "web/src/lib/send.ts",
        "'use server';\nexport async function send() {\n  return 1;\n}\n",
    );
    write("tests/a.spec.js", "test('a', async () => {});\n");
    write(
        "relicdig.yaml",
        "version: 1\nproject: vite-app\nfrontend: { root: web/src, mode: proxy, proxy: { upstream: \"http://127.0.0.1:1\" } }\ne2e: { root: tests }\n",
    );
    let run_dir = d.join(".relicdig");
    let out = bin()
        .current_dir(d)
        .args(["scan", "--json", "--run-dir"])
        .arg(&run_dir)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(out).unwrap();
    assert!(!text.contains("Next.js:"), "{text}");
    let done = text
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|v| v["event"] == "scan_done")
        .expect("scan_done event");
    let paths: Vec<&str> = done["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "web/src/app/layout.tsx",
            "web/src/app/page.tsx",
            "web/src/lib/send.ts"
        ]
    );
}

#[test]
fn invalid_config_exits_2_with_line_numbers() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("relicdig.yaml"),
        "version: 1\nfrontend: { rot: src }\ne2e: { root: tests }\n",
    )
    .unwrap();
    bin()
        .current_dir(tmp.path())
        .arg("scan")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("relicdig.yaml:2"))
        .stderr(predicate::str::contains("did you mean `root`?"));
}

#[test]
fn missing_config_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    bin()
        .current_dir(tmp.path())
        .arg("scan")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("relicdig init"));
}

#[test]
fn init_writes_a_config_that_scans() {
    let tmp = tempfile::tempdir().unwrap();
    for d in ["frontend/src", "backend/src", "tests"] {
        std::fs::create_dir_all(tmp.path().join(d)).unwrap();
    }
    std::fs::write(tmp.path().join("frontend/src/index.html"), "<html></html>").unwrap();
    std::fs::write(
        tmp.path().join("frontend/src/app.js"),
        "function a() { return 1; }\n",
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("backend/src/server.js"),
        "function b() { return 2; }\n",
    )
    .unwrap();
    for format in ["yaml", "json", "txt"] {
        bin()
            .current_dir(tmp.path())
            .args(["init", "--force", "--format", format])
            .assert()
            .success();
        bin()
            .current_dir(tmp.path())
            .args(["-c", &format!("relicdig.{format}"), "scan"])
            .assert()
            .success();
    }
    // refuses to overwrite
    bin()
        .current_dir(tmp.path())
        .args(["init"])
        .assert()
        .code(2);
}

#[test]
fn publish_and_impact_need_a_config() {
    let tmp = tempfile::tempdir().unwrap();
    for cmd in [
        vec!["publish", "--dry-run"],
        vec!["impact", "--base", "HEAD"],
    ] {
        bin()
            .current_dir(tmp.path())
            .args(&cmd)
            .assert()
            .code(2)
            .stderr(predicate::str::contains("relicdig.yaml"));
    }
}

// ---- relicdig suggest (against a stored run and a mock provider) ----

const RUN_ID: &str = "20261213T185735Z-82b2ef";

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A run folder holding shop-node's stored results.
fn stored_run() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("runs").join(RUN_ID);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(
        repo().join("crates/rd-suggest/src/testdata/shop-node.results.json"),
        dir.join("results.json"),
    )
    .unwrap();
    std::fs::write(tmp.path().join("latest"), RUN_ID).unwrap();
    tmp
}

fn suggest(run_dir: &std::path::Path) -> Command {
    let mut c = bin();
    c.current_dir(repo())
        .env_remove("OSTRA_API_KEY")
        .arg("--run-dir")
        .arg(run_dir)
        .arg("suggest");
    c
}

#[test]
fn suggest_needs_a_provider() {
    let run = stored_run();
    suggest(run.path())
        .assert()
        .code(2)
        .stderr(predicate::str::contains("no AI provider is set"));
}

#[test]
fn suggest_dry_run_saves_the_prompt_and_sends_nothing() {
    let run = stored_run();
    suggest(run.path())
        .args(["--provider", "testrelic", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "9 gaps · 2 test files · testrelic (ostra-pro)",
        ))
        .stdout(predicate::str::contains("nothing sent (--dry-run)"));
    let dir = run.path().join("runs").join(RUN_ID);
    let prompt = std::fs::read_to_string(dir.join("suggestions/prompt.md")).unwrap();
    assert!(prompt.contains("## g1 · backend/src/checkout.js · function `refund()`"));
    assert!(
        !dir.join("suggestions.json").exists(),
        "a dry run writes no suggestions"
    );
}

#[test]
fn suggest_reports_a_missing_key_and_exits_3() {
    let run = stored_run();
    suggest(run.path())
        .args(["--provider", "testrelic"])
        .assert()
        .code(3)
        .stderr(predicate::str::contains("OSTRA_API_KEY is not set"));
    let file: serde_json::Value = serde_json::from_slice(
        &std::fs::read(
            run.path()
                .join("runs")
                .join(RUN_ID)
                .join("suggestions.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(file["status"], "failed");
    assert_eq!(file["error"]["kind"], "key_missing");
}

#[test]
fn suggest_with_a_mock_provider_writes_suggestions_and_the_report() {
    use rd_suggest::mock::{MockServer, Reply};
    let answer = std::fs::read_to_string(repo().join("tests/golden/suggest-answer.json")).unwrap();
    let server = MockServer::start(vec![Reply::openai_stream(&answer)]);
    let run = stored_run();
    suggest(run.path())
        .args([
            "--provider",
            "openai-compatible",
            "--model",
            "mock-model",
            "--base-url",
        ])
        .arg(format!("{}/v1", server.url))
        .assert()
        .success()
        .stdout(predicate::str::contains("8 back in"))
        .stdout(predicate::str::contains(
            "kept 7 · dropped 1 (pointed at an unknown gap)",
        ))
        .stdout(predicate::str::contains(
            "would reach 9 of 9 gaps · 6,214 in / 3,087 out tokens",
        ))
        .stdout(predicate::str::contains("7 suggested tests for run"));
    let dir = run.path().join("runs").join(RUN_ID);
    let file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("suggestions.json")).unwrap()).unwrap();
    assert_eq!(file["status"], "ok");
    assert_eq!(file["suggestions"].as_array().unwrap().len(), 7);
    assert_eq!(
        file["suggestions"][0]["title"],
        "Refund an order once, then reject a second refund"
    );
    assert_eq!(file["dropped"][0]["gaps"][0], "g12");
    assert!(dir.join("suggestions/response.json").is_file());
    let data = std::fs::read_to_string(dir.join("report/data.js")).unwrap();
    assert!(
        data.contains(r#""suggest":{"state":"ok""#),
        "the report carries the suggestions"
    );
    // The CLI sends one request (rd-suggest's own tests count exactly one).
    // Some Windows antivirus web shields proxy a fresh, unsigned binary's
    // loopback HTTP and send an identical copy, so only require that every
    // request the mock saw is that same call.
    let reqs = server.requests();
    assert!(!reqs.is_empty());
    for r in &reqs {
        assert_eq!(
            (r.method.as_str(), r.path.as_str()),
            ("POST", "/v1/chat/completions")
        );
        assert_eq!(r.body, reqs[0].body);
        assert_eq!(
            r.header("authorization"),
            None,
            "no key configured, none sent"
        );
    }
}

// ---- cloud Git commands that need no server ----

/// A binary with its config and cache folders in `dir` and no Git tokens.
fn git_bin(dir: &std::path::Path) -> Command {
    let mut c = bin();
    c.env("RELICDIG_CONFIG_DIR", dir.join("config"))
        .env("RELICDIG_CACHE_DIR", dir.join("cache"))
        .env("RELICDIG_NO_KEYRING", "1");
    for v in [
        "RELICDIG_GITHUB_TOKEN",
        "RELICDIG_GITLAB_TOKEN",
        "RELICDIG_BITBUCKET_TOKEN",
        "RELICDIG_AZURE_TOKEN",
        "GITHUB_TOKEN",
        "CI_JOB_TOKEN",
        "SYSTEM_ACCESSTOKEN",
    ] {
        c.env_remove(v);
    }
    c
}

#[test]
fn init_from_git_needs_a_terminal() {
    let tmp = tempfile::tempdir().unwrap();
    git_bin(tmp.path())
        .current_dir(tmp.path())
        .args(["init", "--from-git"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("needs a terminal"));
    assert!(!tmp.path().join("relicdig.yaml").exists());
}

#[test]
fn repos_list_without_a_credential_says_how_to_log_in() {
    let tmp = tempfile::tempdir().unwrap();
    git_bin(tmp.path())
        .args(["repos", "list", "gitlab", "--host", "gitlab.acme.io"])
        .assert()
        .code(3)
        .stderr(predicate::str::contains(
            "relicdig auth login gitlab --host gitlab.acme.io",
        ));
    git_bin(tmp.path())
        .args(["repos", "list", "azure", "--host", "tfs.acme.io"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("not supported in v1"));
}

#[test]
fn bitbucket_login_needs_a_token() {
    let tmp = tempfile::tempdir().unwrap();
    git_bin(tmp.path())
        .args(["auth", "login", "bitbucket", "--insecure-storage"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("--with-token"));
}

#[test]
fn cache_clean_removes_clones_and_old_runs() {
    let tmp = tempfile::tempdir().unwrap();
    git_bin(tmp.path())
        .args(["cache", "clean"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("--repos"));

    let mirror = tmp
        .path()
        .join("cache/repos/github/github.com/acme/web.git");
    std::fs::create_dir_all(&mirror).unwrap();
    git_bin(tmp.path())
        .args(["cache", "clean", "--repos"])
        .assert()
        .success();
    assert!(!tmp.path().join("cache/repos").exists());

    // Three runs; keep the newest one. Its worktree stays, the others go.
    let out = tmp.path().join("out");
    let work = out.join("work");
    for (id, wt) in [
        ("20261201T000000Z-aaaaaa", "web@111111111111"),
        ("20261202T000000Z-bbbbbb", "web@222222222222"),
        ("20261203T000000Z-cccccc", "web@333333333333"),
    ] {
        let dir = out.join("runs").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(work.join(wt)).unwrap();
        let results = serde_json::json!({
            "schema_version": 1,
            "tool": { "name": "relicdig", "version": "0" },
            "run": { "id": id, "project": "p", "started_at": "x", "wall_ms": 0, "workers": 1, "mode": "spawn", "config_sha256": "" },
            "sources": [{ "name": "web", "kind": "git", "path": work.join(wt).display().to_string() }],
            "files": [], "tests": [], "warnings": []
        });
        std::fs::write(dir.join("results.json"), results.to_string()).unwrap();
    }
    std::fs::write(out.join("latest"), "20261203T000000Z-cccccc").unwrap();
    git_bin(tmp.path())
        .current_dir(tmp.path())
        .arg("--run-dir")
        .arg(&out)
        .args(["cache", "clean", "--runs", "--keep", "1"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Removed 2 old runs and 2 unused worktrees",
        ));
    assert!(out.join("runs/20261203T000000Z-cccccc").is_dir());
    assert!(!out.join("runs/20261201T000000Z-aaaaaa").exists());
    assert!(work.join("web@333333333333").is_dir());
    assert!(!work.join("web@111111111111").exists());
}

#[test]
fn doctor_checks_the_tools_without_a_config() {
    let tmp = tempfile::tempdir().unwrap();
    let out = bin()
        .current_dir(tmp.path())
        .arg("doctor")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    // 0 when git and node are installed, 3 when one is missing.
    assert!(matches!(out.status.code(), Some(0 | 3)), "{text}");
    assert!(text.contains("no relicdig.yaml here"), "{text}");
    assert!(text.contains("git"), "{text}");
}

#[test]
fn doctor_reports_an_invalid_config_as_a_usage_error() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("relicdig.yaml"),
        "version: 1\nfrontend: { root: nope }\n",
    )
    .unwrap();
    bin().current_dir(tmp.path()).arg("doctor").assert().code(2);
}
