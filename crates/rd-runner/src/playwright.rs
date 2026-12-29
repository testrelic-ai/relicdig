// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Playwright adapter, spawn mode: one Playwright process per test.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use process_wrap::tokio::{CommandWrap, KillOnDrop};
use rd_model::TestStatus;
use serde_json::Value;

use crate::{Outcome, Result, Runner, RunnerError, TestCase, strip_ansi};

#[derive(Debug, Clone)]
pub struct Playwright {
    /// The e2e root; commands run here.
    pub cwd: PathBuf,
    /// e.g. `npx playwright test`.
    pub command: String,
    pub project: Option<String>,
    pub base_url_env: String,
    pub env: Vec<(String, String)>,
    /// Where JSON reports are written.
    pub tmp_dir: PathBuf,
    /// Playwright version from the last `--list` report.
    pub version: Arc<Mutex<Option<String>>>,
    /// IDs that need more than a file and line to select a single test.
    pub shared_cases: Arc<Mutex<HashSet<String>>>,
}

/// Quote one argument for the platform shell.
pub fn quote(arg: &str) -> String {
    if cfg!(windows) {
        format!("\"{}\"", arg.replace('"', "\"\""))
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

fn shell(line: &str) -> CommandWrap {
    #[cfg(windows)]
    {
        let arg = format!("/d /s /c \"{line}\"");
        CommandWrap::with_new("cmd.exe", move |c| {
            c.raw_arg(&arg);
        })
    }
    #[cfg(not(windows))]
    {
        let line = line.to_string();
        CommandWrap::with_new("sh", move |c| {
            c.arg("-c").arg(&line);
        })
    }
}

/// Run a shell line in its own process group with output appended to `log`.
/// Returns `None` when it ran past `timeout` and was killed.
async fn run_shell(
    line: &str,
    cwd: &Path,
    env: &[(String, String)],
    timeout: Duration,
    log: &Path,
) -> Result<Option<i32>> {
    if let Some(parent) = log.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
    let err = file.try_clone()?;
    let mut cmd = shell(line);
    cmd.command_mut()
        .current_dir(cwd)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(err));
    #[cfg(windows)]
    cmd.wrap(process_wrap::tokio::JobObject);
    #[cfg(unix)]
    cmd.wrap(process_wrap::tokio::ProcessGroup::leader());
    cmd.wrap(KillOnDrop);
    tracing::debug!(%line, cwd = %cwd.display(), "runner command");
    let mut child = cmd
        .spawn()
        .map_err(|e| RunnerError::Spawn(format!("{line}: {e}")))?;
    let waited = tokio::time::timeout(timeout, child.wait()).await;
    match waited {
        Ok(Ok(status)) => Ok(Some(status.code().unwrap_or(-1))),
        Ok(Err(e)) => Err(RunnerError::Io(e)),
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            Ok(None)
        }
    }
}

fn tail(path: &Path, n: usize) -> String {
    let text = std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let text = strip_ansi(&text);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// A spec found in a JSON report.
struct Spec<'a> {
    file: String,
    line: u32,
    column: u32,
    title: String,
    tests: &'a [Value],
}

fn walk<'a>(suite: &'a Value, titles: &mut Vec<String>, top: bool, out: &mut Vec<Spec<'a>>) {
    let pushed = if top {
        false
    } else if let Some(t) = suite["title"].as_str().filter(|t| !t.is_empty()) {
        titles.push(t.to_string());
        true
    } else {
        false
    };
    if let Some(specs) = suite["specs"].as_array() {
        for s in specs {
            let mut full = titles.clone();
            full.push(s["title"].as_str().unwrap_or_default().to_string());
            out.push(Spec {
                file: s["file"]
                    .as_str()
                    .or(suite["file"].as_str())
                    .unwrap_or_default()
                    .replace('\\', "/"),
                line: s["line"].as_u64().unwrap_or(0) as u32,
                column: s["column"].as_u64().unwrap_or(0) as u32,
                title: full.join(" › "),
                tests: s["tests"].as_array().map(Vec::as_slice).unwrap_or(&[]),
            });
        }
    }
    if let Some(children) = suite["suites"].as_array() {
        for c in children {
            walk(c, titles, false, out);
        }
    }
    if pushed {
        titles.pop();
    }
}

fn specs(report: &Value) -> Vec<Spec<'_>> {
    let mut out = Vec::new();
    if let Some(suites) = report["suites"].as_array() {
        for s in suites {
            walk(s, &mut Vec::new(), true, &mut out);
        }
    }
    out
}

/// The project to run: configured, else the first in the Playwright config.
fn pick_project(report: &Value, configured: Option<&str>) -> Option<String> {
    if let Some(p) = configured {
        return Some(p.to_string());
    }
    if let Some(p) = report["config"]["projects"]
        .as_array()
        .and_then(|ps| ps.first())
        .and_then(|p| p["name"].as_str())
    {
        return Some(p.to_string());
    }
    specs(report)
        .iter()
        .flat_map(|s| s.tests.iter())
        .find_map(|t| t["projectName"].as_str().map(String::from))
}

/// Tests for one project, as [`TestCase`]s.
pub fn parse_list(report: &Value, configured_project: Option<&str>) -> Vec<TestCase> {
    let Some(project) = pick_project(report, configured_project) else {
        return Vec::new();
    };
    specs(report)
        .into_iter()
        .filter(|s| {
            s.tests
                .iter()
                .any(|t| t["projectName"].as_str().unwrap_or_default() == project)
        })
        .map(|s| TestCase {
            id: rd_model::test_id(&project, &s.file, &s.title),
            project: project.clone(),
            file: s.file,
            line: s.line,
            column: s.column,
            title: s.title,
        })
        .collect()
}

// Count before applying any RelicDig title filter. Playwright still sees
// siblings that the user omitted from the run.
fn shared_cases(tests: &[TestCase]) -> HashSet<String> {
    fn location(t: &TestCase) -> (&str, u32) {
        (&t.file, t.line)
    }
    let mut counts = HashMap::new();
    for test in tests {
        *counts.entry(location(test)).or_insert(0usize) += 1;
    }
    tests
        .iter()
        .filter(|t| counts[&location(t)] > 1)
        .map(|t| t.id.clone())
        .collect()
}

// Playwright test lists match literal title components, including describe
// groups. Never interpolate user-provided titles into the shell command.
fn test_list_entry(test: &TestCase) -> Result<String> {
    let entry = format!("[{}] › {} › {}", test.project, test.file, test.title);
    if entry.contains(['\r', '\n'])
        || test
            .title
            .split(" › ")
            .any(|part| part.is_empty() || part.trim() != part)
    {
        return Err(RunnerError::Spawn(format!(
            "cannot select a single Playwright test at {}:{} with this title; use separate declaration lines",
            test.file, test.line
        )));
    }
    Ok(entry)
}

// A mixed trace cannot be separated after execution. Ignore dependency
// projects, but never publish a sibling's traffic as the requested test's.
fn checked_outcome(report: &Value, test: &TestCase) -> Result<Outcome> {
    for spec in specs(report) {
        if spec.file == test.file && spec.title == test.title {
            continue;
        }
        if spec.tests.iter().any(|t| {
            t["projectName"] == test.project
                && t["results"].as_array().is_some_and(|r| !r.is_empty())
        }) {
            return Err(RunnerError::Spawn(format!(
                "Playwright also ran '{}' while selecting '{}'; refusing to attribute mixed coverage",
                spec.title, test.title
            )));
        }
    }
    Ok(parse_outcome(report, test))
}

fn first_error(v: &Value) -> Option<String> {
    let msg = v["error"]["message"].as_str().or_else(|| {
        v["errors"]
            .as_array()
            .and_then(|e| e.first())
            .and_then(|e| e["message"].as_str())
    })?;
    let mut s = strip_ansi(msg);
    if s.len() > 4000 {
        let mut cut = 4000;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push('…');
    }
    Some(s)
}

/// The outcome of one test from a JSON report.
pub fn parse_outcome(report: &Value, test: &TestCase) -> Outcome {
    let all = specs(report);
    let spec = all
        .iter()
        .find(|s| s.file == test.file && s.line == test.line && s.title == test.title)
        .or_else(|| {
            all.iter()
                .find(|s| s.file == test.file && s.title == test.title)
        });
    let Some(spec) = spec else {
        let global = report["errors"]
            .as_array()
            .and_then(|e| e.first())
            .and_then(|e| first_error(&serde_json::json!({ "error": e })));
        return Outcome {
            status: TestStatus::Failed,
            duration_ms: 0,
            error: Some(global.unwrap_or_else(|| {
                format!("Playwright did not run `{}:{}`", test.file, test.line)
            })),
        };
    };
    let Some(t) = spec
        .tests
        .iter()
        .find(|t| t["projectName"].as_str().unwrap_or_default() == test.project)
    else {
        return Outcome {
            status: TestStatus::Failed,
            duration_ms: 0,
            error: Some(format!("no result for project `{}`", test.project)),
        };
    };
    let result = t["results"].as_array().and_then(|r| r.last());
    let result_status = result.and_then(|r| r["status"].as_str()).unwrap_or("");
    let status = match (t["status"].as_str().unwrap_or(""), result_status) {
        ("skipped", _) | (_, "skipped") => TestStatus::Skipped,
        ("expected" | "flaky", _) => TestStatus::Passed,
        (_, "timedOut") => TestStatus::TimedOut,
        _ => TestStatus::Failed,
    };
    Outcome {
        status,
        duration_ms: result.and_then(|r| r["duration"].as_u64()).unwrap_or(0),
        error: if status.is_failure() {
            result.and_then(first_error)
        } else {
            None
        },
    }
}

impl Playwright {
    /// The Playwright version the last `list` reported, if any.
    pub fn version(&self) -> Option<String> {
        self.version.lock().ok().and_then(|v| v.clone())
    }

    fn report_path(&self, kind: &str) -> PathBuf {
        self.tmp_dir
            .join(format!("{kind}-{}.json", uuid::Uuid::new_v4().simple()))
    }

    fn base_env(&self, base_url: &str, report: &Path) -> Vec<(String, String)> {
        let mut env = self.env.clone();
        env.push((self.base_url_env.clone(), base_url.to_string()));
        env.push((
            "PLAYWRIGHT_JSON_OUTPUT_FILE".into(),
            report.display().to_string(),
        ));
        env.push(("FORCE_COLOR".into(), "0".into()));
        env
    }

    fn read_report(path: &Path) -> Option<Value> {
        let data = std::fs::read(path).ok()?;
        let _ = std::fs::remove_file(path);
        serde_json::from_slice(&data).ok()
    }
}

#[async_trait]
impl Runner for Playwright {
    fn name(&self) -> &'static str {
        "playwright"
    }

    fn version(&self) -> Option<String> {
        Playwright::version(self)
    }

    async fn list(&self, log: &Path) -> Result<Vec<TestCase>> {
        std::fs::create_dir_all(&self.tmp_dir)?;
        let report = self.report_path("list");
        let mut line = format!("{} --list --reporter=json", self.command);
        if let Some(p) = &self.project {
            line.push_str(&format!(" --project={}", quote(p)));
        }
        // The suite may read its base URL at config time; give it a harmless one.
        let env = self.base_env("http://127.0.0.1:9", &report);
        let code = run_shell(&line, &self.cwd, &env, Duration::from_secs(180), log).await?;
        let Some(json) = Self::read_report(&report) else {
            let message = match code {
                None => "`playwright --list` timed out".to_string(),
                Some(c) => format!("`{line}` exited with code {c} and wrote no JSON report"),
            };
            return Err(RunnerError::List {
                message,
                tail: tail(log, 30),
            });
        };
        if let Ok(mut v) = self.version.lock() {
            *v = json["config"]["version"].as_str().map(String::from);
        }
        let tests = parse_list(&json, self.project.as_deref());
        if tests.is_empty() {
            if let Some(err) = json["errors"]
                .as_array()
                .and_then(|e| e.first())
                .and_then(|e| e["message"].as_str())
            {
                return Err(RunnerError::List {
                    message: strip_ansi(err),
                    tail: tail(log, 30),
                });
            }
        }
        *self.shared_cases.lock().unwrap_or_else(|e| e.into_inner()) = shared_cases(&tests);
        Ok(tests)
    }

    async fn run_one(
        &self,
        test: &TestCase,
        base_url: &str,
        timeout: Duration,
        log: &Path,
    ) -> Result<Outcome> {
        std::fs::create_dir_all(&self.tmp_dir)?;
        let report = self.report_path("run");
        let shared = self
            .shared_cases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&test.id);
        // Keep the file alive until the child exits, including on Windows.
        let list;
        let selector = if shared {
            list = tempfile::NamedTempFile::new_in(&self.tmp_dir)?;
            writeln!(list.as_file(), "{}", test_list_entry(test)?)?;
            format!(
                "--test-list={}",
                quote(&std::path::absolute(list.path())?.to_string_lossy())
            )
        } else {
            quote(&format!("{}:{}", test.file, test.line))
        };
        let line = format!(
            "{} {} --project={} --reporter=json --retries=0 --workers=1",
            self.command,
            selector,
            quote(&test.project)
        );
        let env = self.base_env(base_url, &report);
        let started = Instant::now();
        let code = run_shell(&line, &self.cwd, &env, timeout, log).await?;
        let Some(code) = code else {
            return Ok(Outcome {
                status: TestStatus::TimedOut,
                duration_ms: started.elapsed().as_millis() as u64,
                error: Some(format!(
                    "the test process ran longer than {}s and was stopped",
                    timeout.as_secs()
                )),
            });
        };
        match Self::read_report(&report) {
            Some(json) => checked_outcome(&json, test),
            None => Ok(Outcome {
                status: TestStatus::Failed,
                duration_ms: started.elapsed().as_millis() as u64,
                error: Some(format!(
                    "Playwright exited with code {code} without a JSON report:\n{}",
                    tail(log, 20)
                )),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn report() -> Value {
        json!({
            "config": { "projects": [{ "name": "chromium" }, { "name": "firefox" }] },
            "suites": [{
                "title": "checkout.spec.js", "file": "checkout.spec.js",
                "specs": [],
                "suites": [{
                    "title": "checkout", "file": "checkout.spec.js",
                    "specs": [
                        { "title": "guest pays with card", "file": "checkout.spec.js", "line": 6, "column": 3,
                          "tests": [
                            { "projectName": "chromium", "status": "expected", "results": [{ "status": "passed", "duration": 287 }] },
                            { "projectName": "firefox", "status": "expected", "results": [] }
                          ] },
                        { "title": "declined card shows error", "file": "checkout.spec.js", "line": 14, "column": 3,
                          "tests": [{ "projectName": "chromium", "status": "unexpected",
                                      "results": [{ "status": "failed", "duration": 2100,
                                                    "error": { "message": "\u{1b}[31mError: expect(locator).toHaveText(expected)\u{1b}[39m" } }] }] }
                    ]
                }]
            }],
            "errors": []
        })
    }

    #[test]
    fn lists_first_project_with_describe_titles() {
        let tests = parse_list(&report(), None);
        let got: Vec<String> = tests
            .iter()
            .map(|t| format!("{} {}:{} {}", t.project, t.file, t.line, t.title))
            .collect();
        assert_eq!(
            got,
            [
                "chromium checkout.spec.js:6 checkout › guest pays with card",
                "chromium checkout.spec.js:14 checkout › declined card shows error"
            ]
        );
        assert_eq!(
            tests[0].id,
            rd_model::test_id(
                "chromium",
                "checkout.spec.js",
                "checkout › guest pays with card"
            )
        );
        assert_eq!(parse_list(&report(), Some("firefox")).len(), 1);
    }

    #[test]
    fn outcomes_and_errors() {
        let r = report();
        let tests = parse_list(&r, None);
        let ok = parse_outcome(&r, &tests[0]);
        assert_eq!(
            (ok.status, ok.duration_ms, ok.error.clone()),
            (TestStatus::Passed, 287, None)
        );
        let bad = parse_outcome(&r, &tests[1]);
        assert_eq!(bad.status, TestStatus::Failed);
        assert_eq!(
            bad.error.as_deref(),
            Some("Error: expect(locator).toHaveText(expected)")
        );
    }

    #[test]
    fn shared_location_uses_literal_project_file_and_nested_title() {
        let mut json = report();
        let specs = &mut json["suites"][0]["suites"][0]["specs"];
        specs[1]["line"] = json!(6);
        specs[1]["title"] = json!("guest pays with card [2] (A+B) $5");
        let tests = parse_list(&json, None);
        assert_eq!(shared_cases(&tests).len(), 2);
        assert_eq!(
            test_list_entry(&tests[1]).unwrap(),
            "[chromium] › checkout.spec.js › checkout › guest pays with card [2] (A+B) $5"
        );
        assert!(checked_outcome(&json, &tests[0]).is_err());
        json["suites"][0]["suites"][0]["specs"][1]["tests"][0]["results"] = json!([]);
        assert_eq!(
            checked_outcome(&json, &tests[0]).unwrap().status,
            TestStatus::Passed
        );
    }

    #[test]
    fn separate_locations_and_invalid_list_entries() {
        let mut tests = parse_list(&report(), None);
        assert!(shared_cases(&tests).is_empty());
        tests[1].line = tests[0].line;
        tests[1].file = "other.spec.js".into();
        assert!(shared_cases(&tests).is_empty());
        tests[1].title = "one\nother.spec.js".into();
        assert!(test_list_entry(&tests[1]).is_err());
    }

    #[test]
    fn shell_quoting() {
        if cfg!(windows) {
            assert_eq!(quote("a b.spec.js:3"), "\"a b.spec.js:3\"");
        } else {
            assert_eq!(quote("it's.spec.js:3"), "'it'\\''s.spec.js:3'");
        }
    }
}
