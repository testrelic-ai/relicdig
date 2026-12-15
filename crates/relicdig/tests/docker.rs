// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The example apps with their backends in Docker Compose services, compared
//! to the same hand-verified golden files as the local runs (milestone M7),
//! plus the Docker-only checks: a crash restarts the service, a stale image
//! and an image without coverage.py stop the run with exit code 3, and no
//! containers are left behind.
//!
//! These need Docker with Compose v2, Node, and the examples' `npm ci` with
//! Playwright's Chromium, so they only run with `RELICDIG_E2E_DOCKER=1`
//! (Linux CI). The helpers repeat those of `examples.rs` so the two files
//! stay independent.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::{Value, json};

fn enabled() -> bool {
    std::env::var_os("RELICDIG_E2E_DOCKER").is_some()
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Run {
    code: i32,
    stderr: String,
    results: Option<Value>,
}

fn run(example: &str, args: &[&str], run_dir: &Path) -> Run {
    let mut cmd = Command::cargo_bin("relicdig").unwrap();
    cmd.current_dir(root().join("examples").join(example))
        .env("NO_COLOR", "1")
        .args(["--run-dir"])
        .arg(run_dir)
        .args(args);
    let output = cmd.output().unwrap();
    let code = output.status.code().unwrap_or(-1);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let latest = std::fs::read_to_string(run_dir.join("latest"))
        .ok()
        .map(|s| run_dir.join(s.trim()))
        .or_else(|| {
            std::fs::read_link(run_dir.join("latest"))
                .ok()
                .map(|p| run_dir.join(p))
        });
    let results = latest
        .and_then(|l| serde_json::from_slice(&std::fs::read(l.join("results.json")).ok()?).ok());
    eprintln!("relicdig exited {code}; stderr:\n{stderr}");
    Run {
        code,
        stderr,
        results,
    }
}

/// The same normalisation as `examples.rs`: per test, status, request lines,
/// and per file the block names and lines.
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
                let blocks: Vec<&str> = c["blocks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|b| names[b.as_str().unwrap()].as_str())
                    .collect();
                if tiers[fid] == "frontend" {
                    fe += blocks.len();
                } else {
                    be += blocks.len();
                }
                files.insert(
                    paths[fid].clone(),
                    json!({ "blocks": blocks, "lines_hit": c["lines_hit"], "lines_miss": c["lines_miss"] }),
                );
            }
            let requests: Vec<String> = t["requests"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| {
                    format!(
                        "{} {} {}",
                        r["method"].as_str().unwrap(),
                        r["path"].as_str().unwrap(),
                        r["status"]
                    )
                })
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

/// Docker runs must give exactly the local, hand-verified results.
fn assert_matches_local_golden(name: &str, results: &Value) {
    let path = root().join("tests/golden").join(format!("{name}.json"));
    let want = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\r\n", "\n");
    let text = serde_json::to_string_pretty(&normalise(results)).unwrap() + "\n";
    assert!(
        want == text,
        "{name} in Docker differs from tests/golden/{name}.json; actual:\n{text}"
    );
}

/// No container of any RelicDig project is left (they are named `rd-...`).
fn assert_no_containers_left() {
    let out = std::process::Command::new("docker")
        .args([
            "ps",
            "-a",
            "--filter",
            "label=com.docker.compose.project",
            "--format",
            "{{.Label \"com.docker.compose.project\"}} {{.Names}}",
        ])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let left: Vec<&str> = text.lines().filter(|l| l.starts_with("rd-")).collect();
    assert!(left.is_empty(), "containers left behind: {left:?}");
}

/// `--workers 2`, or `None` while this build refuses it (M7's parallel
/// stacks land separately; the check turns on by itself once they do).
fn two_workers(example: &str, config: &str, run_dir: &Path) -> Option<Run> {
    let r = run(
        example,
        &["-c", config, "run", "--json", "--workers", "2"],
        run_dir,
    );
    if r.code == 2 && r.stderr.contains("parallel stacks (workers > 1)") {
        eprintln!("skipped: this build has no --workers yet");
        return None;
    }
    Some(r)
}

#[test]
fn shop_node_in_docker_matches_the_local_golden_file() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOCKER=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = run(
        "shop-node",
        &["-c", "relicdig.docker.yaml", "run", "--json"],
        tmp.path(),
    );
    assert_eq!(
        r.code, 1,
        "one test fails on purpose, so the exit code is 1"
    );
    let results = r.results.expect("results.json");
    assert_eq!(results["run"]["backends"][0]["runtime"], "node");
    assert_eq!(results["run"]["telemetry"]["backend_crashes"], 0);
    assert_matches_local_golden("shop-node", &results);
    // The run folder keeps the override and the container logs.
    let dir = tmp
        .path()
        .join("runs")
        .join(results["run"]["id"].as_str().unwrap());
    let ov = std::fs::read_to_string(dir.join("compose.w0.override.yml")).unwrap();
    assert!(
        ov.contains("\"127.0.0.1::4000\"") && ov.contains("\"127.0.0.1::9229\""),
        "{ov}"
    );
    assert!(
        ov.contains("target: /relicdig") && ov.contains("read_only: true"),
        "{ov}"
    );
    let log = std::fs::read_to_string(dir.join("logs/docker-db-w0.log")).unwrap_or_default();
    assert!(
        log.contains("ready to accept connections"),
        "the Postgres dependency ran: {log}"
    );
    assert_no_containers_left();
}

#[test]
fn shop_python_in_docker_matches_the_local_golden_file() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOCKER=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = run(
        "shop-python",
        &["-c", "relicdig.docker.yaml", "run", "--json"],
        tmp.path(),
    );
    assert_eq!(
        r.code, 1,
        "one test fails on purpose, so the exit code is 1"
    );
    let results = r.results.expect("results.json");
    assert_eq!(results["run"]["backends"][0]["runtime"], "python");
    assert_matches_local_golden("shop-python", &results);
    let dir = tmp
        .path()
        .join("runs")
        .join(results["run"]["id"].as_str().unwrap());
    let ov = std::fs::read_to_string(dir.join("compose.w0.override.yml")).unwrap();
    assert!(
        ov.contains("\"RELICDIG_TOKEN\": \"${RELICDIG_DOCKER_TOKEN}\""),
        "the agent's token never goes into the file: {ov}"
    );
    assert!(ov.contains("\"RELICDIG_SOURCE\": \"/srv/app\""), "{ov}");
    assert_no_containers_left();
}

#[test]
fn shop_node_with_its_frontend_in_docker_matches_the_local_golden_file() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOCKER=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = run(
        "shop-node",
        &["-c", "relicdig.docker-web.yaml", "run", "--json"],
        tmp.path(),
    );
    assert_eq!(
        r.code, 1,
        "one test fails on purpose, so the exit code is 1"
    );
    let results = r.results.expect("results.json");
    assert_eq!(results["run"]["frontend_mode"], "proxy");
    assert_eq!(
        results["warnings"],
        json!([]),
        "nginx serves the files as they are on disk"
    );
    assert_matches_local_golden("shop-node", &results);
    assert_no_containers_left();
}

/// `next dev` in a container (examples/shop-next/compose.yaml, the example
/// folder bind-mounted at /app) as the backend that is also the frontend's
/// dev server (`frontend.proxy.backend`). Browser and server source maps
/// name container paths; both tiers must map back to the repo's files, test
/// by test, as in the local run. Needs the example's `npm ci` on the Linux
/// host: the container uses its node_modules.
#[test]
fn shop_next_dev_server_in_docker_matches_the_local_golden_file() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOCKER=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = run(
        "shop-next",
        &["-c", "relicdig.docker.yaml", "run", "--json"],
        tmp.path(),
    );
    assert_eq!(
        r.code, 1,
        "one test fails on purpose, so the exit code is 1"
    );
    let results = r.results.expect("results.json");
    assert_eq!(results["run"]["frontend_mode"], "proxy");
    assert_eq!(results["run"]["backends"][0]["runtime"], "node");
    assert_eq!(results["warnings"], json!([]));
    // Per test: frontend blocks (browser maps through the container path),
    // backend blocks (server maps through the same path), requests.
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
    let expect = [
        ("checkout › declined card shows error", 9, 6, 1),
        ("checkout › empty card number blocked", 6, 3, 0),
        ("checkout › guest pays with card", 9, 7, 1),
        ("coupon › apply valid coupon", 7, 4, 1),
        ("coupon › reject expired coupon", 7, 5, 1),
    ];
    let expect: Vec<(String, u64, u64, usize)> = expect
        .iter()
        .map(|(t, f, b, q)| (t.to_string(), *f, *b, *q))
        .collect();
    assert_eq!(table, expect);
    assert_matches_local_golden("shop-next", &results);
    assert_no_containers_left();
}

#[test]
fn shop_node_in_docker_with_two_workers() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOCKER=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let Some(r) = two_workers("shop-node", "relicdig.docker.yaml", tmp.path()) else {
        return;
    };
    assert_eq!(r.code, 1);
    let results = r.results.expect("results.json");
    assert_matches_local_golden("shop-node", &results);
    let workers: std::collections::BTreeSet<u64> = results["tests"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["worker"].as_u64())
        .collect();
    assert_eq!(workers.len(), 2, "both workers ran tests: {workers:?}");
    assert_no_containers_left();
}

#[test]
fn shop_python_in_docker_with_two_workers() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOCKER=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let Some(r) = two_workers("shop-python", "relicdig.docker.yaml", tmp.path()) else {
        return;
    };
    assert_eq!(r.code, 1);
    assert_matches_local_golden("shop-python", &r.results.expect("results.json"));
    assert_no_containers_left();
}

#[test]
fn shop_node_in_docker_survives_a_backend_crash() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOCKER=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = run(
        "shop-node",
        &[
            "-c",
            "relicdig.docker-crash.yaml",
            "run",
            "--json",
            "--filter",
            "coupon",
        ],
        tmp.path(),
    );
    assert_eq!(r.code, 5, "a collector failure exits 5");
    let results = r.results.expect("results.json");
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
    assert_eq!(
        tests[1]["status"], "passed",
        "the service restarted, the collector attached again and the next test ran"
    );
    assert_eq!(tests[1]["requests"][0]["status"], 400);
    assert_eq!(results["run"]["telemetry"]["backend_crashes"], 1);
    assert_no_containers_left();
}

#[test]
fn a_stale_image_stops_the_run() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOCKER=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = run(
        "shop-node",
        &["-c", "relicdig.docker-stale.yaml", "run"],
        tmp.path(),
    );
    assert_eq!(r.code, 3, "a mismatch between image and repo exits 3");
    assert!(
        r.stderr.contains("backend/src/coupons.js (differs)"),
        "names the file: {}",
        r.stderr
    );
    assert!(!r.stderr.contains("server.js (differs)"), "{}", r.stderr);
    assert_no_containers_left();
}

#[test]
fn an_image_without_coverage_py_stops_the_run() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOCKER=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = run(
        "shop-python",
        &["-c", "relicdig.docker-nocov.yaml", "run"],
        tmp.path(),
    );
    assert_eq!(r.code, 3, "a missing requirement exits 3");
    assert!(
        r.stderr.contains("coverage>=7.4 is required"),
        "one clear line: {}",
        r.stderr
    );
    assert_no_containers_left();
}
