// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! End-to-end runs of the example apps, compared to hand-verified golden files.
//!
//! These need Node, the examples' `npm install` and Playwright browsers, so they
//! only run with `RELICDIG_E2E=1`. `RELICDIG_BLESS=1` rewrites the
//! golden files (review the diff by hand before committing it).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::{Value, json};

fn enabled() -> bool {
    std::env::var_os("RELICDIG_E2E").is_some()
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run(example: &str, extra: &[&str], env: &[(&str, &str)], run_dir: &Path) -> (i32, Value) {
    let mut cmd = Command::cargo_bin("relicdig").unwrap();
    cmd.current_dir(root().join("examples").join(example))
        .env("NO_COLOR", "1")
        .args(["run", "--json", "--run-dir"])
        .arg(run_dir)
        .args(extra);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let output = cmd.output().unwrap();
    let code = output.status.code().unwrap_or(-1);
    let latest = std::fs::read_to_string(run_dir.join("latest"))
        .ok()
        .map(|s| run_dir.join(s.trim()))
        .or_else(|| {
            std::fs::read_link(run_dir.join("latest"))
                .ok()
                .map(|p| run_dir.join(p))
        })
        .unwrap_or_else(|| {
            panic!(
                "no run written; stderr:\n{}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    let results: Value =
        serde_json::from_slice(&std::fs::read(latest.join("results.json")).unwrap()).unwrap();
    (code, results)
}

/// The parts of results.json that must not change between runs and machines:
/// per test, status, request lines, and per file the block names and lines.
fn normalise(results: &Value) -> Value {
    let mut paths = BTreeMap::new();
    let mut names = BTreeMap::new();
    let mut tiers = BTreeMap::new();
    for f in results["files"].as_array().unwrap() {
        let id = f["id"].as_str().unwrap().to_string();
        // A file in two tiers (a Next.js module used by browser and server
        // code) has two records; the second one's scope tells them apart.
        let path = f["path"].as_str().unwrap();
        let path = match f["scope"].as_str() {
            Some(scope) => format!("{path} [{scope}]"),
            None => path.to_string(),
        };
        paths.insert(id.clone(), path);
        tiers.insert(id, f["tier"].as_str().unwrap().to_string());
        for b in f["blocks"].as_array().unwrap() {
            names.insert(
                b["id"].as_str().unwrap().to_string(),
                b["name"].as_str().unwrap().to_string(),
            );
        }
    }
    let mut tests: Vec<Value> = results["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            let mut fe = 0;
            let mut be = 0;
            let mut files = BTreeMap::new();
            for (fid, c) in t["coverage"].as_object().unwrap() {
                let blocks: Vec<&str> = c["blocks"].as_array().unwrap().iter().map(|b| names[b.as_str().unwrap()].as_str()).collect();
                if tiers[fid] == "frontend" {
                    fe += blocks.len();
                } else {
                    be += blocks.len();
                }
                files.insert(paths[fid].clone(), json!({ "blocks": blocks, "lines_hit": c["lines_hit"], "lines_miss": c["lines_miss"] }));
            }
            let requests: Vec<String> = t["requests"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| format!("{} {} {}", r["method"].as_str().unwrap(), r["path"].as_str().unwrap(), r["status"]))
                .collect();
            json!({
                "title": t["title"], "id": t["id"], "status": t["status"],
                "frontend_blocks": fe, "backend_blocks": be, "requests": requests, "files": files,
            })
        })
        .collect();
    tests.sort_by(|a, b| a["title"].as_str().cmp(&b["title"].as_str()));
    let files: Vec<Value> = results["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let mut v = json!({ "id": f["id"], "tier": f["tier"], "path": f["path"], "blocks": f["blocks"].as_array().unwrap().len(), "code_lines": f["code_lines"] });
            if let Some(scope) = f.get("scope").filter(|s| !s.is_null()) {
                v["scope"] = scope.clone();
            }
            v
        })
        .collect();
    json!({ "files": files, "tests": tests })
}

/// Per test: title, frontend blocks, backend blocks and number of requests.
fn table(n: &Value) -> Vec<(String, u64, u64, usize)> {
    n["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["title"].as_str().unwrap().to_string(),
                t["frontend_blocks"].as_u64().unwrap(),
                t["backend_blocks"].as_u64().unwrap(),
                t["requests"].as_array().unwrap().len(),
            )
        })
        .collect()
}

fn owned(rows: &[(&str, u64, u64, usize)]) -> Vec<(String, u64, u64, usize)> {
    rows.iter()
        .map(|(t, f, b, r)| (t.to_string(), *f, *b, *r))
        .collect()
}

/// The block names a test hit in one file (by path, as `normalise` keys it).
fn blocks_of<'a>(n: &'a Value, title: &str, path: &str) -> Vec<&'a str> {
    let t = n["tests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["title"] == title)
        .unwrap_or_else(|| panic!("no test {title}"));
    t["files"][path]["blocks"]
        .as_array()
        .map(|b| b.iter().map(|b| b.as_str().unwrap()).collect())
        .unwrap_or_default()
}

fn check_golden(name: &str, actual: &Value) {
    let path = root().join("tests/golden").join(format!("{name}.json"));
    let text = serde_json::to_string_pretty(actual).unwrap() + "\n";
    if std::env::var_os("RELICDIG_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &text).unwrap();
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    assert!(
        want == text,
        "{name} differs from tests/golden/{name}.json; actual:\n{text}"
    );
}

#[test]
fn shop_node_matches_golden() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (code, results) = run("shop-node", &[], &[], tmp.path());
    assert_eq!(code, 1, "one test fails on purpose, so the exit code is 1");
    let n = normalise(&results);
    // The hand-verified per-test table from the build spec.
    let table: Vec<(String, u64, u64, usize)> = n["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["title"].as_str().unwrap().to_string(),
                t["frontend_blocks"].as_u64().unwrap(),
                t["backend_blocks"].as_u64().unwrap(),
                t["requests"].as_array().unwrap().len(),
            )
        })
        .collect();
    let expect = [
        ("checkout › declined card shows error", 3, 6, 1),
        ("checkout › empty card number blocked", 3, 0, 0),
        ("checkout › guest pays with card", 3, 7, 1),
        ("coupon › apply valid coupon", 4, 4, 1),
        ("coupon › reject expired coupon", 4, 5, 1),
    ];
    let expect: Vec<(String, u64, u64, usize)> = expect
        .iter()
        .map(|(t, f, b, r)| (t.to_string(), *f, *b, *r))
        .collect();
    assert_eq!(table, expect);
    // The receipt runs 50 ms after the response and must belong to "guest pays".
    let guest = n["tests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["title"] == "checkout › guest pays with card")
        .unwrap();
    let blocks = &guest["files"]["backend/src/checkout.js"]["blocks"];
    assert!(
        blocks.as_array().unwrap().contains(&json!("sendReceipt()")),
        "{blocks}"
    );
    check_golden("shop-node", &n);
}

#[test]
fn shop_node_survives_a_backend_crash() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("crash.marker");
    let marker = marker.to_string_lossy().into_owned();
    let (code, results) = run(
        "shop-node",
        &["-c", "relicdig.crash.yaml", "--filter", "coupon"],
        &[("SHOP_CRASH_MARKER", &marker)],
        &tmp.path().join("out"),
    );
    assert_eq!(code, 5, "a collector failure exits 5");
    let tests = results["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 2);
    assert_eq!(tests[0]["status"], "infra_error");
    assert!(
        tests[0]["error"]
            .as_str()
            .unwrap()
            .contains("exited during the test")
    );
    assert_eq!(
        tests[0]["requests"][0]["status"], 0,
        "the request that crashed the backend is kept"
    );
    assert_eq!(
        tests[1]["status"], "passed",
        "the stack restarted and the next test ran"
    );
    assert_eq!(tests[1]["requests"][0]["status"], 400);
}

#[test]
fn shop_node_suggests_the_missing_tests() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E=1");
        return;
    }
    use rd_suggest::mock::{MockServer, Reply};
    let answer = std::fs::read_to_string(root().join("tests/golden/suggest-answer.json")).unwrap();
    let server = MockServer::start(vec![Reply::openai_stream(&answer)]);
    let tmp = tempfile::tempdir().unwrap();
    let url = format!("{}/v1", server.url);
    let (code, results) = run(
        "shop-node",
        &["-c", "relicdig.suggest.yaml", "--suggest"],
        &[("RD_MOCK_AI_URL", &url)],
        tmp.path(),
    );
    assert_eq!(code, 1, "suggestions never change the exit code");
    let run_dir = tmp
        .path()
        .join("runs")
        .join(results["run"]["id"].as_str().unwrap());
    let tel = &results["run"]["telemetry"];
    assert_eq!(tel["backend_crashes"], 0);
    assert_eq!(results["run"]["runner"]["name"], "playwright");
    assert!(results["run"]["runner"]["version"].is_string());

    let file: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("suggestions.json")).unwrap()).unwrap();
    assert_eq!(file["status"], "ok");
    let titles: Vec<&str> = file["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles.len(), 7);
    assert_eq!(
        titles[0],
        "Refund an order once, then reject a second refund"
    );
    let gaps: Vec<&str> = file["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap())
        .collect();
    assert_eq!(gaps.len(), 9, "every gap of the run is numbered");
    assert_eq!(file["dropped"][0]["gaps"][0], "g12");

    let prompt = std::fs::read_to_string(run_dir.join("suggestions/prompt.md")).unwrap();
    assert!(
        prompt.contains("test('guest pays with card'"),
        "the test files went to the model"
    );
    assert!(
        prompt.contains("Tests: Playwright "),
        "with the runner version"
    );
    let reqs = server.requests();
    assert_eq!(reqs.len(), 1);
    assert!(
        reqs[0]
            .body
            .contains("## g9 · frontend/src/app.js · branch `catch`")
    );
    let data = std::fs::read_to_string(run_dir.join("report/data.js")).unwrap();
    assert!(data.contains(r#""suggest":{"state":"ok""#));
}

/// The Python example also needs Python with `examples/shop-python/requirements.txt`
/// installed (first `python` on PATH) and the copied Playwright suite's
/// `npm ci`, so it runs only with `RELICDIG_E2E_PYTHON=1`.
fn python_enabled() -> bool {
    std::env::var_os("RELICDIG_E2E_PYTHON").is_some()
}

#[test]
fn shop_python_matches_golden() {
    if !python_enabled() {
        eprintln!("skipped: set RELICDIG_E2E_PYTHON=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (code, results) = run("shop-python", &[], &[], tmp.path());
    assert_eq!(code, 1, "one test fails on purpose, so the exit code is 1");
    assert_eq!(results["run"]["backends"][0]["runtime"], "python");
    let n = normalise(&results);
    let table: Vec<(String, u64, u64, usize)> = n["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["title"].as_str().unwrap().to_string(),
                t["frontend_blocks"].as_u64().unwrap(),
                t["backend_blocks"].as_u64().unwrap(),
                t["requests"].as_array().unwrap().len(),
            )
        })
        .collect();
    // The same frontend and tests as shop-node; the FastAPI backend has its
    // own blocks (16: one function per endpoint, no request router).
    let expect = [
        ("checkout › declined card shows error", 3, 4, 1),
        ("checkout › empty card number blocked", 3, 0, 0),
        ("checkout › guest pays with card", 3, 4, 1),
        ("coupon › apply valid coupon", 4, 2, 1),
        ("coupon › reject expired coupon", 4, 3, 1),
    ];
    let expect: Vec<(String, u64, u64, usize)> = expect
        .iter()
        .map(|(t, f, b, r)| (t.to_string(), *f, *b, *r))
        .collect();
    assert_eq!(table, expect);
    // The receipt runs 50 ms after the response and must belong to "guest pays".
    let guest = n["tests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["title"] == "checkout › guest pays with card")
        .unwrap();
    let blocks = &guest["files"]["app/checkout.py"]["blocks"];
    assert!(
        blocks
            .as_array()
            .unwrap()
            .contains(&json!("send_receipt()")),
        "{blocks}"
    );
    check_golden("shop-python", &n);
}

#[test]
fn shop_python_survives_a_backend_crash() {
    if !python_enabled() {
        eprintln!("skipped: set RELICDIG_E2E_PYTHON=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("crash.marker");
    let marker = marker.to_string_lossy().into_owned();
    let (code, results) = run(
        "shop-python",
        &["-c", "relicdig.crash.yaml", "--filter", "coupon"],
        &[("SHOP_CRASH_MARKER", &marker)],
        &tmp.path().join("out"),
    );
    assert_eq!(code, 5, "a collector failure exits 5");
    let tests = results["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 2);
    assert_eq!(tests[0]["status"], "infra_error");
    assert!(
        tests[0]["error"]
            .as_str()
            .unwrap()
            .contains("exited during the test"),
        "{}",
        tests[0]["error"]
    );
    // Killed mid-request: the gateway answers 502, or the window closes first (0).
    let status = &tests[0]["requests"][0]["status"];
    assert!(
        *status == 502 || *status == 0,
        "the request that crashed the backend is kept: {status}"
    );
    assert_eq!(
        tests[1]["status"], "passed",
        "the stack restarted and the next test ran"
    );
    assert_eq!(tests[1]["requests"][0]["status"], 400);
}

/// The C# example also needs the .NET SDK and Playwright for .NET's browsers,
/// so it runs only with `RELICDIG_E2E_DOTNET=1`.
fn dotnet_enabled() -> bool {
    std::env::var_os("RELICDIG_E2E_DOTNET").is_some()
}

#[test]
fn shop_dotnet_matches_golden() {
    if !dotnet_enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOTNET=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (code, results) = run("shop-dotnet", &[], &[], tmp.path());
    assert_eq!(code, 1, "one test fails on purpose, so the exit code is 1");
    assert_eq!(results["run"]["runner"]["name"], "dotnet test");
    let n = normalise(&results);
    let table: Vec<(String, u64, u64, usize)> = n["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["title"].as_str().unwrap().to_string(),
                t["frontend_blocks"].as_u64().unwrap(),
                t["backend_blocks"].as_u64().unwrap(),
                t["requests"].as_array().unwrap().len(),
            )
        })
        .collect();
    // The same frontend and API as shop-node; the C# backend has its own blocks
    // (one lambda per endpoint, no request router).
    let expect = [
        ("CheckoutTests › declined card shows error", 3, 4, 1),
        ("CheckoutTests › empty card number blocked", 3, 0, 0),
        ("CheckoutTests › guest pays with card", 3, 5, 1),
        ("CouponTests › apply valid coupon", 4, 2, 1),
        ("CouponTests › reject expired coupon", 4, 3, 1),
    ];
    let expect: Vec<(String, u64, u64, usize)> = expect
        .iter()
        .map(|(t, f, b, r)| (t.to_string(), *f, *b, *r))
        .collect();
    assert_eq!(table, expect);
    // The receipt runs 50 ms after the response and must belong to "guest pays".
    let guest = n["tests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["title"] == "CheckoutTests › guest pays with card")
        .unwrap();
    let blocks = &guest["files"]["backend/Orders.cs"]["blocks"];
    assert!(
        blocks
            .as_array()
            .unwrap()
            .contains(&json!("Orders.SendReceipt(Order)")),
        "{blocks}"
    );
    check_golden("shop-dotnet", &n);
}

#[test]
fn shop_dotnet_survives_a_backend_crash() {
    if !dotnet_enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOTNET=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("crash.marker");
    let marker = marker.to_string_lossy().into_owned();
    let (code, results) = run(
        "shop-dotnet",
        &["-c", "relicdig.crash.yaml", "--filter", "CouponTests"],
        &[("SHOP_CRASH_MARKER", &marker)],
        &tmp.path().join("out"),
    );
    assert_eq!(code, 5, "a collector failure exits 5");
    let tests = results["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 2);
    assert_eq!(tests[0]["status"], "infra_error");
    assert!(
        tests[0]["error"]
            .as_str()
            .unwrap()
            .contains("exited during the test"),
        "{}",
        tests[0]["error"]
    );
    // Killed mid-request: the gateway answers 502, or the window closes first (0).
    let status = &tests[0]["requests"][0]["status"];
    assert!(
        *status == 502 || *status == 0,
        "the request that crashed the backend is kept: {status}"
    );
    assert_eq!(
        tests[1]["status"], "passed",
        "the stack restarted and the next test ran"
    );
    assert_eq!(tests[1]["requests"][0]["status"], 400);
}

#[test]
fn shop_vite_matches_golden() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (code, results) = run("shop-vite", &[], &[], tmp.path());
    assert_eq!(code, 1, "one test fails on purpose, so the exit code is 1");
    assert_eq!(
        results["warnings"],
        json!([]),
        "every module maps through Vite's source maps"
    );
    assert_eq!(results["run"]["frontend_mode"], "proxy");
    let n = normalise(&results);
    let table: Vec<(String, u64, u64, usize)> = n["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["title"].as_str().unwrap().to_string(),
                t["frontend_blocks"].as_u64().unwrap(),
                t["backend_blocks"].as_u64().unwrap(),
                t["requests"].as_array().unwrap().len(),
            )
        })
        .collect();
    // Hand-verified (docs/decisions/0011): the React app's blocks on the
    // .tsx files, and the tsx-run TypeScript backend matching shop-node.
    let expect = [
        ("checkout › declined card shows error", 8, 6, 1),
        ("checkout › empty card number blocked", 5, 0, 0),
        ("checkout › guest pays with card", 8, 7, 1),
        ("coupon › apply valid coupon", 8, 4, 1),
        ("coupon › reject expired coupon", 9, 5, 1),
    ];
    let expect: Vec<(String, u64, u64, usize)> = expect
        .iter()
        .map(|(t, f, b, r)| (t.to_string(), *f, *b, *r))
        .collect();
    assert_eq!(table, expect);
    let guest = n["tests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["title"] == "checkout › guest pays with card")
        .unwrap();
    let blocks = &guest["files"]["backend/src/checkout.ts"]["blocks"];
    assert!(
        blocks.as_array().unwrap().contains(&json!("sendReceipt()")),
        "{blocks}"
    );
    check_golden("shop-vite", &n);
}

#[test]
fn shop_vite_hot_reloads_through_the_gateway() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E=1");
        return;
    }
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let tmp = tempfile::tempdir().unwrap();
    let example = root().join("examples/shop-vite");
    let mut serve = std::process::Command::new(assert_cmd::cargo::cargo_bin("relicdig"))
        .current_dir(&example)
        .env("NO_COLOR", "1")
        .args(["serve", "--json", "--run-dir"])
        .arg(tmp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(serve.stdout.take().unwrap()).lines();
    let mut url = None;
    for line in lines.by_ref() {
        let line = line.unwrap();
        let event: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        if event["event"] == "stack_ready" {
            url = event["gateway"].as_str().map(str::to_string);
            break;
        }
    }
    let url = url.expect("serve never reported stack_ready");
    let module = example.join("tests/node_modules/@playwright/test");
    let status = std::process::Command::new("node")
        .arg(root().join("tests/proxy/hmr.cjs"))
        .arg(&url)
        .arg(example.join("frontend/src/Heading.tsx"))
        .env("PLAYWRIGHT_MODULE", &module)
        .status()
        .unwrap();
    // Enter ends the session and writes the report.
    serve.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
    let code = serve.wait().unwrap();
    for _ in lines {}
    assert!(status.success(), "the HMR check failed");
    assert!(code.success(), "serve exited with {code}");
    let latest = std::fs::read_to_string(tmp.path().join("latest"))
        .ok()
        .map(|s| tmp.path().join(s.trim()))
        .or_else(|| {
            std::fs::read_link(tmp.path().join("latest"))
                .ok()
                .map(|p| tmp.path().join(p))
        })
        .unwrap();
    let results: Value =
        serde_json::from_slice(&std::fs::read(latest.join("results.json")).unwrap()).unwrap();
    assert_eq!(results["run"]["mode"], "manual");
    let n = normalise(&results);
    let session = &n["tests"][0];
    assert_eq!(session["title"], "manual session");
    let app = &session["files"]["frontend/src/App.tsx"]["blocks"];
    assert!(
        app.as_array().unwrap().contains(&json!("onApply()")),
        "the session recorded the coupon form: {app}"
    );
    assert_eq!(session["backend_blocks"], 4, "{session}");
}

/// shop-vite's frontend under webpack-dev-server with webpack's default
/// development devtool, `eval`: every module is an `eval` string with no
/// source map. The gateway matches each module to the file its `sourceURL`
/// names, by block names, and says so in one `no_sourcemap` warning per file.
#[test]
fn shop_vite_webpack_eval_matches_golden() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (code, results) = run(
        "shop-vite",
        &["-c", "relicdig.webpack.yaml"],
        &[],
        tmp.path(),
    );
    assert_eq!(code, 1, "one test fails on purpose, so the exit code is 1");
    assert_eq!(results["run"]["frontend_mode"], "proxy");
    let n = normalise(&results);
    // The warnings are part of this golden file: each names a file and the
    // eval module it was found in.
    let mut warnings: Vec<String> = results["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            format!(
                "{} {}",
                w["code"].as_str().unwrap(),
                w["message"].as_str().unwrap()
            )
        })
        .collect();
    warnings.sort();
    let mut golden = n.clone();
    golden["warnings"] = json!(warnings);
    check_golden("shop-vite-webpack", &golden);
    // Matching by name loses nothing in this app: the blocks and lines equal
    // those Vite's source maps give.
    assert_golden("shop-vite", &n, "webpack eval");
}

// ---- M7: parallel stacks, fixture mode, repeats ----------------------------

/// The golden file as committed (never blessed from here).
fn assert_golden(name: &str, actual: &Value, how: &str) {
    let path = root().join("tests/golden").join(format!("{name}.json"));
    let want: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(
        &want == actual,
        "{how}: {name} differs from tests/golden/{name}.json; actual:\n{}",
        serde_json::to_string_pretty(actual).unwrap()
    );
}

/// Runs `example` with `extra` and checks it against its golden file, with
/// every test having run on `want_workers` distinct stacks at most.
fn same_as_golden(example: &str, golden: &str, extra: &[&str], how: &str) -> Value {
    let tmp = tempfile::tempdir().unwrap();
    let (code, results) = run(example, extra, &[], tmp.path());
    let summary: Vec<String> = results["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| format!("{} [{}] {}", t["title"], t["status"], t["error"]))
        .collect();
    assert_eq!(
        code,
        1,
        "{how}: one test fails on purpose; tests:\n{}\nwarnings: {}\ntelemetry: {}",
        summary.join("\n"),
        results["warnings"],
        results["run"]["telemetry"]
    );
    assert_golden(golden, &normalise(&results), how);
    results
}

#[test]
fn shop_node_four_workers_match_one() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E=1");
        return;
    }
    let results = same_as_golden("shop-node", "shop-node", &["--workers", "4"], "--workers 4");
    assert_eq!(results["run"]["workers"], 4);
    let workers: std::collections::BTreeSet<u64> = results["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["worker"].as_u64().unwrap())
        .collect();
    assert!(
        workers.len() > 1,
        "tests ran on several stacks: {workers:?}"
    );
}

#[test]
fn shop_vite_four_workers_match_one() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E=1");
        return;
    }
    same_as_golden("shop-vite", "shop-vite", &["--workers", "4"], "--workers 4");
}

#[test]
fn shop_node_fixture_mode_matches_spawn_mode() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E=1");
        return;
    }
    let results = same_as_golden(
        "shop-node",
        "shop-node",
        &["-c", "relicdig.fixture.yaml"],
        "fixture mode",
    );
    assert_eq!(results["run"]["mode"], "fixture");
    let overhead = results["run"]["telemetry"]["overhead_ms"].as_u64().unwrap();
    // The spec's budget: at most 150 ms per test on top of the test and its settle time.
    assert!(
        overhead <= 150,
        "fixture mode overhead {overhead} ms per test"
    );
    // Two stacks, one Playwright process each.
    same_as_golden(
        "shop-node",
        "shop-node",
        &["-c", "relicdig.fixture.yaml", "--workers", "2"],
        "fixture mode, 2 workers",
    );
}

#[test]
fn shop_node_repeats_agree() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E=1");
        return;
    }
    let results = same_as_golden(
        "shop-node",
        "shop-node",
        &["--repeat", "2", "--workers", "2"],
        "--repeat 2",
    );
    for t in results["tests"].as_array().unwrap() {
        assert_eq!(t["repeats"], 2, "{t}");
        assert_eq!(t["repeat_statuses"].as_array().unwrap().len(), 2);
        assert!(
            t.get("nondeterministic").is_none(),
            "shop-node is deterministic: {t}"
        );
    }
}

#[test]
fn shop_python_four_workers_match_one() {
    if !python_enabled() {
        eprintln!("skipped: set RELICDIG_E2E_PYTHON=1");
        return;
    }
    same_as_golden(
        "shop-python",
        "shop-python",
        &["--workers", "4"],
        "--workers 4",
    );
}

#[test]
fn shop_dotnet_four_workers_match_one() {
    if !dotnet_enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOTNET=1");
        return;
    }
    same_as_golden(
        "shop-dotnet",
        "shop-dotnet",
        &["--workers", "4"],
        "--workers 4",
    );
}

// ---- Next.js: examples/shop-next --------------------------------------------

/// The Next.js example needs its own `npm ci` (Next.js and its compilers are
/// large), so it runs only with `RELICDIG_E2E_NEXT=1`.
fn next_enabled() -> bool {
    std::env::var_os("RELICDIG_E2E_NEXT").is_some()
}

/// `next build` in examples/shop-next, for `next start` (relicdig.start.yaml).
/// Run through `node`: `npx` is a `.cmd` file on Windows.
fn next_build(env: &[(&str, &str)]) {
    let mut cmd = std::process::Command::new("node");
    cmd.current_dir(root().join("examples/shop-next"))
        .args(["node_modules/next/dist/bin/next", "build"])
        .env("NEXT_TELEMETRY_DISABLED", "1");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "next build failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Hand-verified (examples/shop-next/README.md): `next dev`, with Turbopack
/// and with webpack. The frontend is shop-vite's plus the `useEffect`
/// callback that marks the page hydrated, minus api.ts's coupon call (a
/// server action here). The backend is the page, the layout, the shared
/// formatTotal() rendered on the server, and the route handler or action.
const SHOP_NEXT_DEV: [(&str, u64, u64, usize); 5] = [
    ("checkout › declined card shows error", 9, 6, 1),
    ("checkout › empty card number blocked", 6, 3, 0),
    ("checkout › guest pays with card", 9, 7, 1),
    ("coupon › apply valid coupon", 7, 4, 1),
    ("coupon › reject expired coupon", 7, 5, 1),
];

/// The server code each test runs, the same in every mode.
fn check_shop_next_server(n: &Value) {
    // The receipt goes out 50 ms after the response and must belong to "guest pays".
    let route = blocks_of(
        n,
        "checkout › guest pays with card",
        "app/api/checkout/route.ts",
    );
    assert!(
        route.contains(&"sendReceipt()") && route.contains(&"setTimeout callback"),
        "{route:?}"
    );
    // The coupon is a server action, posted to the page's URL.
    let action = blocks_of(n, "coupon › reject expired coupon", "app/actions.ts");
    assert!(action.contains(&"applyCoupon()"), "{action:?}");
    for t in n["tests"].as_array().unwrap() {
        let title = t["title"].as_str().unwrap();
        assert_eq!(blocks_of(n, title, "app/page.tsx"), ["Page()"], "{title}");
        // format.ts is in both tiers: the server renders the total too.
        assert_eq!(
            blocks_of(n, title, "app/format.ts [backend:next]"),
            ["formatTotal()"],
            "{title}"
        );
    }
}

#[test]
fn shop_next_matches_golden() {
    if !next_enabled() {
        eprintln!("skipped: set RELICDIG_E2E_NEXT=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (code, results) = run("shop-next", &[], &[], tmp.path());
    assert_eq!(code, 1, "one test fails on purpose, so the exit code is 1");
    assert_eq!(
        results["warnings"],
        json!([]),
        "every client chunk maps through Turbopack's index maps"
    );
    assert_eq!(results["run"]["frontend_mode"], "proxy");
    let n = normalise(&results);
    assert_eq!(table(&n), owned(&SHOP_NEXT_DEV));
    check_shop_next_server(&n);
    check_golden("shop-next", &n);
}

#[test]
fn shop_next_webpack_dev_matches_golden() {
    if !next_enabled() {
        eprintln!("skipped: set RELICDIG_E2E_NEXT=1");
        return;
    }
    // `next dev --webpack` serves eval modules with inline maps; the results
    // equal Turbopack's.
    let results = same_as_golden(
        "shop-next",
        "shop-next",
        &["-c", "relicdig.webpack.yaml"],
        "next dev --webpack",
    );
    assert_eq!(results["warnings"], json!([]));
}

#[test]
fn shop_next_two_workers_match_one() {
    if !next_enabled() {
        eprintln!("skipped: set RELICDIG_E2E_NEXT=1");
        return;
    }
    // next.config.ts gives each worker's `next dev` its own distDir.
    let results = same_as_golden("shop-next", "shop-next", &["--workers", "2"], "--workers 2");
    assert_eq!(results["run"]["workers"], 2);
    assert_eq!(results["warnings"], json!([]));
}

#[test]
fn shop_next_production_matches_golden() {
    if !next_enabled() {
        eprintln!("skipped: set RELICDIG_E2E_NEXT=1");
        return;
    }
    next_build(&[]);
    let tmp = tempfile::tempdir().unwrap();
    let (code, results) = run("shop-next", &["-c", "relicdig.start.yaml"], &[], tmp.path());
    assert_eq!(code, 1, "one test fails on purpose, so the exit code is 1");
    assert_eq!(results["warnings"], json!([]));
    let n = normalise(&results);
    // The minifier removes frontend blocks: formatTotal() is inlined into
    // App(), and both `if (!result.ok) … else …` become `?:` expressions, so
    // each test has one or two blocks fewer than under `next dev`. The
    // server code keeps every block.
    let expect = [
        ("checkout › declined card shows error", 7, 6, 1),
        ("checkout › empty card number blocked", 5, 3, 0),
        ("checkout › guest pays with card", 7, 7, 1),
        ("coupon › apply valid coupon", 5, 4, 1),
        ("coupon › reject expired coupon", 5, 5, 1),
    ];
    assert_eq!(table(&n), owned(&expect));
    check_shop_next_server(&n);
    check_golden("shop-next-start", &n);
}

#[test]
fn shop_next_without_browser_maps_warns() {
    if !next_enabled() {
        eprintln!("skipped: set RELICDIG_E2E_NEXT=1");
        return;
    }
    // A production build with no browser source maps: nothing maps the
    // minified chunks to the .tsx files, and the run says how to fix it.
    next_build(&[("SHOP_BROWSER_MAPS", "off")]);
    let tmp = tempfile::tempdir().unwrap();
    let (code, results) = run("shop-next", &["-c", "relicdig.start.yaml"], &[], tmp.path());
    assert_eq!(code, 1, "one test fails on purpose, so the exit code is 1");
    let warnings = results["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0]["code"], "frontend_not_instrumented");
    let message = warnings[0]["message"].as_str().unwrap();
    assert!(
        message.contains("productionBrowserSourceMaps: true"),
        "{message}"
    );
    // No frontend block is hit; the server code is measured as with maps.
    let n = normalise(&results);
    let expect: Vec<(String, u64, u64, usize)> = owned(&SHOP_NEXT_DEV)
        .into_iter()
        .map(|(t, _, b, r)| (t, 0, b, r))
        .collect();
    assert_eq!(table(&n), expect);
    check_shop_next_server(&n);
}

#[test]
fn shop_next_hot_reloads_through_the_gateway() {
    if !next_enabled() {
        eprintln!("skipped: set RELICDIG_E2E_NEXT=1");
        return;
    }
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let tmp = tempfile::tempdir().unwrap();
    let example = root().join("examples/shop-next");
    let mut serve = std::process::Command::new(assert_cmd::cargo::cargo_bin("relicdig"))
        .current_dir(&example)
        .env("NO_COLOR", "1")
        .args(["serve", "--json", "--run-dir"])
        .arg(tmp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(serve.stdout.take().unwrap()).lines();
    let mut url = None;
    for line in lines.by_ref() {
        let line = line.unwrap();
        let event: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        if event["event"] == "stack_ready" {
            url = event["gateway"].as_str().map(str::to_string);
            break;
        }
    }
    let url = url.expect("serve never reported stack_ready");
    let module = example.join("tests/node_modules/@playwright/test");
    let status = std::process::Command::new("node")
        .arg(root().join("tests/proxy/hmr-next.cjs"))
        .arg(&url)
        .arg(example.join("app/App.tsx"))
        .env("PLAYWRIGHT_MODULE", &module)
        .status()
        .unwrap();
    // Enter ends the session and writes the report.
    serve.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
    let code = serve.wait().unwrap();
    for _ in lines {}
    assert!(status.success(), "the HMR check failed");
    assert!(code.success(), "serve exited with {code}");
    let latest = std::fs::read_to_string(tmp.path().join("latest"))
        .ok()
        .map(|s| tmp.path().join(s.trim()))
        .or_else(|| {
            std::fs::read_link(tmp.path().join("latest"))
                .ok()
                .map(|p| tmp.path().join(p))
        })
        .unwrap();
    let results: Value =
        serde_json::from_slice(&std::fs::read(latest.join("results.json")).unwrap()).unwrap();
    assert_eq!(results["run"]["mode"], "manual");
    let n = normalise(&results);
    assert_eq!(n["tests"][0]["title"], "manual session");
    // onApply() first ran after the edit: its hits came from the updated
    // module the gateway put counters in.
    let app = blocks_of(&n, "manual session", "app/App.tsx");
    assert!(
        app.contains(&"onApply()") && app.contains(&"else of if (!result.ok)"),
        "the session recorded the edited coupon handler: {app:?}"
    );
    let edited = results["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["code"] == "source_edited" && w["file"] == "app/App.tsx");
    assert!(edited, "{}", results["warnings"]);
    let action = blocks_of(&n, "manual session", "app/actions.ts");
    assert!(action.contains(&"applyCoupon()"), "{action:?}");
}
