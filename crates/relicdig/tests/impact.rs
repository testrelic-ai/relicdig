// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `impact` and `publish` on a Git copy of examples/shop-node, against a
//! recorded run of it (`tests/data/shop-node-results.json`), with scripted
//! diffs. No browser or Node needed.

use std::path::{Path, PathBuf};
use std::process::Command;

use assert_cmd::cargo::cargo_bin;
use serde_json::Value;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn baseline() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/shop-node-results.json")
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    let text = std::fs::read_to_string(from).unwrap().replace("\r\n", "\n");
    std::fs::write(to, text).unwrap();
}

/// shop-node's sources, specs and config in a fresh repository, committed.
fn repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let src = root().join("examples/shop-node");
    for f in [
        "relicdig.yaml",
        "frontend/src/app.js",
        "frontend/src/index.html",
        "frontend/src/styles.css",
        "backend/src/server.js",
        "backend/src/checkout.js",
        "backend/src/coupons.js",
        "tests/checkout.spec.js",
        "tests/coupon.spec.js",
        "tests/playwright.config.js",
    ] {
        copy(&src.join(f), &tmp.path().join(f));
    }
    git(tmp.path(), &["init", "-q", "-b", "main"]);
    git(tmp.path(), &["add", "-A"]);
    git(tmp.path(), &["commit", "-q", "-m", "shop"]);
    tmp
}

fn edit(dir: &Path, file: &str, from: &str, to: &str) {
    let p = dir.join(file);
    let text = std::fs::read_to_string(&p).unwrap();
    assert!(text.contains(from), "{file} has no {from:?}");
    std::fs::write(&p, text.replacen(from, to, 1)).unwrap();
}

fn impact(dir: &Path, extra: &[&str]) -> Value {
    let out = Command::new(cargo_bin("relicdig"))
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .args(["impact", "--print", "json", "--run"])
        .arg(baseline())
        .args(extra)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "impact failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn titles(v: &Value) -> Vec<String> {
    v["selected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["title"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_backend_branch_selects_the_one_test_that_ran_it() {
    let r = repo();
    edit(
        r.path(),
        "backend/src/coupons.js",
        "'Coupon expired'",
        "'This coupon has expired'",
    );
    let v = impact(r.path(), &["--base", "HEAD"]);
    assert_eq!(v["all"], false, "{v}");
    assert_eq!(titles(&v), vec!["coupon › reject expired coupon"]);
    assert_eq!(v["uncovered"], serde_json::json!([]));
    // The grep pattern for Playwright.
    let out = Command::new(cargo_bin("relicdig"))
        .current_dir(r.path())
        .args(["impact", "--base", "HEAD", "--run"])
        .arg(baseline())
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "(?:coupon\\.spec\\.js coupon reject expired coupon$)"
    );
}

#[test]
fn a_frontend_branch_selects_the_one_test_that_ran_it() {
    let r = repo();
    edit(
        r.path(),
        "frontend/src/app.js",
        "'Enter a card number'",
        "'Please enter a card number'",
    );
    let v = impact(r.path(), &["--base", "HEAD"]);
    assert_eq!(titles(&v), vec!["checkout › empty card number blocked"]);
}

#[test]
fn code_no_test_ran_selects_nothing_and_is_listed_as_uncovered() {
    let r = repo();
    edit(
        r.path(),
        "backend/src/checkout.js",
        "order.refunded = true;",
        "order.refunded = Date.now();",
    );
    let v = impact(r.path(), &["--base", "HEAD"]);
    assert!(titles(&v).is_empty(), "{v}");
    let uncovered: Vec<&str> = v["uncovered"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert_eq!(uncovered, vec!["refund()"]);
}

#[test]
fn committed_changes_between_two_refs() {
    let r = repo();
    edit(
        r.path(),
        "backend/src/coupons.js",
        "'Coupon expired'",
        "'Expired'",
    );
    git(r.path(), &["commit", "-q", "-am", "wording"]);
    let v = impact(r.path(), &["--base", "HEAD~1", "--head", "HEAD"]);
    assert_eq!(titles(&v), vec!["coupon › reject expired coupon"]);
    assert_eq!(v["base"], "HEAD~1");
}

#[test]
fn new_files_and_config_select_every_test_and_say_why() {
    let r = repo();
    std::fs::write(
        r.path().join("backend/src/receipts.js"),
        "export function send() {\n  return 1;\n}\n",
    )
    .unwrap();
    let v = impact(r.path(), &["--base", "HEAD"]);
    assert_eq!(v["all"], true);
    assert_eq!(titles(&v).len(), 5);
    assert!(
        v["all_reasons"][0]
            .as_str()
            .unwrap()
            .contains("receipts.js")
    );

    let r = repo();
    std::fs::write(r.path().join("package.json"), "{}\n").unwrap();
    let v = impact(r.path(), &["--base", "HEAD"]);
    assert_eq!(v["all"], true);

    // Documentation changes nothing.
    let r = repo();
    std::fs::write(r.path().join("NOTES.md"), "hello\n").unwrap();
    let v = impact(r.path(), &["--base", "HEAD"]);
    assert_eq!(v["all"], false);
    assert!(titles(&v).is_empty());
}

#[test]
fn a_changed_spec_selects_its_tests() {
    let r = repo();
    edit(r.path(), "tests/coupon.spec.js", "'SAVE10'", "'save10'");
    let v = impact(r.path(), &["--base", "HEAD"]);
    assert_eq!(
        titles(&v),
        vec![
            "coupon › apply valid coupon",
            "coupon › reject expired coupon"
        ]
    );
}

fn publish(dir: &Path, env: &[(&str, String)], extra: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(cargo_bin("relicdig"));
    cmd.current_dir(dir)
        .env("NO_COLOR", "1")
        .env("RELICDIG_NO_KEYRING", "1")
        .env_remove("GITHUB_ACTIONS")
        .env_remove("GITLAB_CI")
        .env_remove("TF_BUILD")
        .env_remove("BITBUCKET_WORKSPACE")
        .env_remove("SYSTEM_COLLECTIONURI")
        .args(["publish", "--run"])
        .arg(baseline())
        .args(extra);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn github_env(dir: &Path, api: &str) -> Vec<(&'static str, String)> {
    let event = dir.join("event.json");
    std::fs::write(&event, r#"{"pull_request":{"number":7,"head":{"sha":"0123456789abcdef0123456789abcdef01234567"}}}"#).unwrap();
    vec![
        ("GITHUB_ACTIONS", "true".into()),
        ("GITHUB_REPOSITORY", "acme/shop".into()),
        ("GITHUB_SERVER_URL", "https://github.com".into()),
        ("GITHUB_EVENT_PATH", event.display().to_string()),
        ("GITHUB_BASE_REF", "main".into()),
        ("GITHUB_TOKEN", "ghs_faketoken0123456789".into()),
        ("RELICDIG_GITHUB_API_URL", api.to_string()),
    ]
}

#[test]
fn publish_dry_run_lists_the_change() {
    let r = repo();
    // The PR branch: one change on top of `main`.
    git(r.path(), &["checkout", "-q", "-b", "feature"]);
    edit(
        r.path(),
        "backend/src/checkout.js",
        "order.refunded = true;",
        "order.refunded = Date.now();",
    );
    edit(
        r.path(),
        "backend/src/coupons.js",
        "'Coupon expired'",
        "'Expired'",
    );
    git(r.path(), &["commit", "-q", "-am", "change"]);
    let env = github_env(r.path(), "http://127.0.0.1:9");
    let out = publish(r.path(), &env, &["--dry-run", "--base", "main"]);
    let body = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(body.starts_with("<!-- relicdig:summary -->"), "{body}");
    assert!(body.contains("#### Changed code covered by E2E"), "{body}");
    assert!(
        body.contains("1 of 2 changed lines ran in a test (50%)."),
        "{body}"
    );
    assert!(
        body.contains("[`backend/src/checkout.js:35 refund()`](https://github.com/acme/shop/blob/"),
        "{body}"
    );
    assert!(body.contains("- coupon › reject expired coupon"), "{body}");
    assert!(
        body.contains("| checkout › declined card shows error | failed | frontend |"),
        "{body}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn publish_creates_the_comment_then_edits_it_in_place() {
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let server = MockServer::start().await;
    // First run: no comment yet, so one is created.
    Mock::given(method("GET"))
        .and(path("/repos/acme/shop/issues/7/comments"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            { "id": 1, "body": "an unrelated comment", "html_url": "https://github.com/acme/shop/pull/7#issuecomment-1" }
        ])))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/repos/acme/shop/issues/7/comments"))
        .and(body_string_contains("relicdig:summary"))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!(
            { "id": 99, "body": "<!-- relicdig:summary -->", "html_url": "https://github.com/acme/shop/pull/7#issuecomment-99" }
        )))
        .expect(1)
        .mount(&server)
        .await;
    // Second run: the marker is found, so that comment is edited.
    Mock::given(method("GET"))
        .and(path("/repos/acme/shop/issues/7/comments"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            { "id": 1, "body": "an unrelated comment", "html_url": "x" },
            { "id": 99, "body": "<!-- relicdig:summary -->\nold", "html_url": "https://github.com/acme/shop/pull/7#issuecomment-99" }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/repos/acme/shop/issues/comments/99"))
        .and(body_string_contains("relicdig:summary"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!(
            { "id": 99, "body": "<!-- relicdig:summary -->", "html_url": "https://github.com/acme/shop/pull/7#issuecomment-99" }
        )))
        // The second run, and the third one below.
        .expect(2)
        .mount(&server)
        .await;

    let r = repo();
    let env = github_env(r.path(), &server.uri());
    for _ in 0..2 {
        let out = publish(r.path(), &env, &["--base", "main"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains("issuecomment-99"));
    }
    // The token never shows up in output.
    let out = publish(r.path(), &env, &["--base", "main", "-vv"]);
    assert!(!String::from_utf8_lossy(&out.stderr).contains("ghs_faketoken0123456789"));
}

#[test]
fn publish_without_a_token_says_which_variable() {
    let r = repo();
    let mut env = github_env(r.path(), "http://127.0.0.1:9");
    env.retain(|(k, _)| *k != "GITHUB_TOKEN");
    let out = publish(r.path(), &env, &["--base", "main"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stderr).contains("GITHUB_TOKEN"));
}
