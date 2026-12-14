// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `dotnet test` adapter, spawn mode: one `dotnet test` process per test.
//!
//! For C# end-to-end suites, typically Playwright for .NET on NUnit, MSTest or
//! xUnit. The test project is built once; tests are found by reading the C#
//! files (methods marked `[Test]`, `[Fact]`, `[TestMethod]` and their
//! parameterised forms), and each runs alone with `--no-build --filter`. The
//! outcome comes from a TRX report.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use process_wrap::tokio::{CommandWrap, KillOnDrop};
use quick_xml::events::Event;
use rd_model::TestStatus;

use crate::{Outcome, Result, Runner, RunnerError, TestCase, strip_ansi};

#[derive(Debug, Clone)]
pub struct DotnetTest {
    /// The e2e root, holding the test project.
    pub cwd: PathBuf,
    /// The test project's file name or path relative to `cwd`; found when unset.
    pub project: Option<String>,
    pub base_url_env: String,
    pub env: Vec<(String, String)>,
    /// Where TRX reports are written.
    pub tmp_dir: PathBuf,
    /// Longest wait for the one-off build of the test project.
    pub build_timeout: Duration,
    /// `dotnet` SDK version, read while listing.
    pub version: Arc<Mutex<Option<String>>>,
    /// Test id → fully qualified method name, filled while listing.
    names: Arc<Mutex<HashMap<String, String>>>,
}

impl DotnetTest {
    pub fn new(
        cwd: PathBuf,
        project: Option<String>,
        base_url_env: String,
        tmp_dir: PathBuf,
    ) -> DotnetTest {
        DotnetTest {
            cwd,
            project,
            base_url_env,
            env: Vec::new(),
            tmp_dir,
            build_timeout: Duration::from_secs(600),
            version: Arc::default(),
            names: Arc::default(),
        }
    }

    /// The test project: the configured one, or the only `.csproj` in the root.
    pub fn project_file(&self) -> Result<PathBuf> {
        if let Some(p) = &self.project {
            let path = self.cwd.join(p);
            return if path.is_file() {
                Ok(path)
            } else {
                Err(RunnerError::List {
                    message: format!("the test project {} does not exist", path.display()),
                    tail: String::new(),
                })
            };
        }
        let mut found: Vec<PathBuf> = std::fs::read_dir(&self.cwd)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("csproj"))
            })
            .collect();
        found.sort();
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(RunnerError::List {
                message: format!(
                    "no .csproj in {}; point `e2e.root` at the test project's folder",
                    self.cwd.display()
                ),
                tail: String::new(),
            }),
            _ => Err(RunnerError::List {
                message: format!(
                    "{} has several projects; name one with `e2e.project` ({})",
                    self.cwd.display(),
                    found
                        .iter()
                        .filter_map(|p| p.file_name().and_then(|n| n.to_str()))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                tail: String::new(),
            }),
        }
    }

    fn env(&self, extra: &[(String, String)]) -> Vec<(String, String)> {
        let mut env = vec![
            ("DOTNET_CLI_TELEMETRY_OPTOUT".to_string(), "1".to_string()),
            ("DOTNET_NOLOGO".into(), "1".into()),
            ("DOTNET_SKIP_FIRST_TIME_EXPERIENCE".into(), "1".into()),
            ("MSBUILDDISABLENODEREUSE".into(), "1".into()),
        ];
        env.extend(self.env.iter().cloned());
        env.extend(extra.iter().cloned());
        env
    }
}

/// Run `dotnet <args>` with output appended to `log`; `None` when it ran past
/// `timeout` and was killed.
async fn run_dotnet(
    args: &[String],
    cwd: &Path,
    env: &[(String, String)],
    timeout: Duration,
    log: &Path,
) -> Result<Option<i32>> {
    let dotnet = which_dotnet()?;
    if let Some(parent) = log.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
    {
        use std::io::Write as _;
        let mut f = &file;
        let _ = writeln!(f, "$ dotnet {}", args.join(" "));
    }
    let err = file.try_clone()?;
    let args = args.to_vec();
    let mut cmd = CommandWrap::with_new(&dotnet, move |c| {
        c.args(&args);
    });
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
    let mut child = cmd
        .spawn()
        .map_err(|e| RunnerError::Spawn(format!("dotnet: {e}")))?;
    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => Ok(Some(status.code().unwrap_or(-1))),
        Ok(Err(e)) => Err(RunnerError::Io(e)),
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            Ok(None)
        }
    }
}

fn which_dotnet() -> Result<PathBuf> {
    which_in_path("dotnet").ok_or_else(|| {
        RunnerError::Spawn("`dotnet` was not found on PATH (install the .NET SDK)".into())
    })
}

fn which_in_path(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(&exe))
        .find(|p| p.is_file())
}

fn tail(path: &Path, n: usize) -> String {
    let text = std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let text = strip_ansi(&text);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// A `dotnet test --filter` that matches one test method, including each case
/// of a parameterised NUnit test (`Ns.Class.Method(1)`).
pub fn filter_for(full_name: &str) -> String {
    let escaped: String = full_name
        .chars()
        .flat_map(|c| {
            if matches!(c, '(' | ')' | '&' | '|' | '=' | '!' | '~' | '\\') {
                vec!['\\', c]
            } else {
                vec![c]
            }
        })
        .collect();
    format!("FullyQualifiedName={escaped}|FullyQualifiedName~{escaped}\\(")
}

/// One test result in a TRX report.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct TrxResult {
    outcome: String,
    duration_ms: u64,
    message: String,
    stack: String,
}

/// `00:00:01.2345678` → 1234 ms.
fn trx_duration(s: &str) -> u64 {
    let mut parts = s.split(':');
    let (Some(h), Some(m), Some(sec)) = (parts.next(), parts.next(), parts.next()) else {
        return 0;
    };
    let h: f64 = h.parse().unwrap_or(0.0);
    let m: f64 = m.parse().unwrap_or(0.0);
    let sec: f64 = sec.parse().unwrap_or(0.0);
    ((h * 3600.0 + m * 60.0 + sec) * 1000.0).round() as u64
}

impl TrxResult {
    fn push(&mut self, field: &str, text: &str) {
        if field == "message" {
            self.message.push_str(text);
        } else {
            self.stack.push_str(text);
        }
    }
}

fn trx_results(xml: &str) -> Vec<TrxResult> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut out: Vec<TrxResult> = Vec::new();
    let mut in_result = false;
    let mut field: Option<&'static str> = None;
    loop {
        let event = reader.read_event();
        match event {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e))
                if e.local_name().as_ref() == "UnitTestResult" =>
            {
                let mut r = TrxResult::default();
                for a in e.attributes().flatten() {
                    let v = a
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .unwrap_or_default()
                        .to_string();
                    match a.key.local_name().as_ref() {
                        "outcome" => r.outcome = v,
                        "duration" => r.duration_ms = trx_duration(&v),
                        _ => {}
                    }
                }
                out.push(r);
                // `<UnitTestResult ... />` has no body and no end tag.
                in_result = matches!(event, Ok(Event::Start(_)));
            }
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                "Message" => field = Some("message"),
                "StackTrace" => field = Some("stack"),
                _ => {}
            },
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                "Message" | "StackTrace" => field = None,
                "UnitTestResult" => in_result = false,
                _ => {}
            },
            Ok(Event::Text(t)) => {
                if let (true, Some(f), Some(r)) = (in_result, field, out.last_mut()) {
                    r.push(f, &t.xml10_content());
                }
            }
            Ok(Event::GeneralRef(g)) => {
                if let (true, Some(f), Some(r)) = (in_result, field, out.last_mut()) {
                    let c = match g.resolve_char_ref() {
                        Ok(Some(c)) => Some(c),
                        _ => match &*g {
                            "amp" => Some('&'),
                            "lt" => Some('<'),
                            "gt" => Some('>'),
                            "quot" => Some('"'),
                            "apos" => Some('\''),
                            _ => None,
                        },
                    };
                    if let Some(c) = c {
                        r.push(f, c.encode_utf8(&mut [0; 4]));
                    }
                }
            }
            Ok(Event::CData(t)) => {
                if let (true, Some(f), Some(r)) = (in_result, field, out.last_mut()) {
                    r.push(f, t.as_ref());
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

/// One outcome for all results of a test method (its cases, when parameterised).
fn outcome_from_trx(xml: &str) -> Option<Outcome> {
    let results = trx_results(xml);
    if results.is_empty() {
        return None;
    }
    let duration_ms = results.iter().map(|r| r.duration_ms).sum();
    let failed = results.iter().find(|r| {
        matches!(
            r.outcome.as_str(),
            "Failed" | "Error" | "Aborted" | "Timeout"
        )
    });
    if let Some(f) = failed {
        let mut error = f.message.trim().to_string();
        let stack: Vec<&str> = f
            .stack
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .take(3)
            .collect();
        if !stack.is_empty() {
            error.push('\n');
            error.push_str(&stack.join("\n"));
        }
        let status = if f.outcome == "Timeout" {
            TestStatus::TimedOut
        } else {
            TestStatus::Failed
        };
        return Some(Outcome {
            status,
            duration_ms,
            error: Some(strip_ansi(&error)),
        });
    }
    let status = if results.iter().all(|r| r.outcome == "NotExecuted") {
        TestStatus::Skipped
    } else {
        TestStatus::Passed
    };
    Some(Outcome {
        status,
        duration_ms,
        error: None,
    })
}

#[async_trait]
impl Runner for DotnetTest {
    fn name(&self) -> &'static str {
        "dotnet test"
    }

    fn version(&self) -> Option<String> {
        self.version.lock().ok().and_then(|v| v.clone())
    }

    async fn list(&self, log: &Path) -> Result<Vec<TestCase>> {
        let project = self.project_file()?;
        // The SDK version, for the report.
        if let Ok(dotnet) = which_dotnet() {
            if let Ok(out) = tokio::process::Command::new(dotnet)
                .arg("--version")
                .current_dir(&self.cwd)
                .output()
                .await
            {
                let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !v.is_empty() {
                    if let Ok(mut slot) = self.version.lock() {
                        *slot = Some(v);
                    }
                }
            }
        }
        let args = vec![
            "build".to_string(),
            project.display().to_string(),
            "-nologo".into(),
            // No compiler or MSBuild server outlives the build: RelicDig waits for
            // every process the build starts (they share one job, or process group).
            "--disable-build-servers".into(),
            "-nodeReuse:false".into(),
            "-v:q".into(),
        ];
        match run_dotnet(&args, &self.cwd, &self.env(&[]), self.build_timeout, log).await? {
            Some(0) => {}
            Some(code) => {
                return Err(RunnerError::List {
                    message: format!("`dotnet build` of the tests failed (exit {code})"),
                    tail: tail(log, 30),
                });
            }
            None => {
                return Err(RunnerError::List {
                    message: format!(
                        "`dotnet build` of the tests ran past {}s",
                        self.build_timeout.as_secs()
                    ),
                    tail: tail(log, 30),
                });
            }
        }
        let name = project
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("tests")
            .to_string();
        let found = rd_scan::discover_csharp_tests(&self.cwd).map_err(|e| RunnerError::List {
            message: e.to_string(),
            tail: String::new(),
        })?;
        let mut names = self.names.lock().map_err(|_| RunnerError::List {
            message: "internal error: test name table is poisoned".into(),
            tail: String::new(),
        })?;
        let mut out = Vec::new();
        for t in found {
            let Some(full) = t.full_name else { continue };
            let id = rd_model::test_id(&name, &t.file, &full);
            names.insert(id.clone(), full);
            out.push(TestCase {
                id,
                project: name.clone(),
                file: t.file,
                line: t.line,
                column: 1,
                title: t.title,
            });
        }
        Ok(out)
    }

    async fn run_one(
        &self,
        test: &TestCase,
        base_url: &str,
        timeout: Duration,
        log: &Path,
    ) -> Result<Outcome> {
        let full = self
            .names
            .lock()
            .ok()
            .and_then(|n| n.get(&test.id).cloned())
            .ok_or_else(|| RunnerError::Spawn(format!("unknown test `{}`", test.title)))?;
        let project = self.project_file()?;
        let dir = self
            .tmp_dir
            .join(format!("trx-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir)?;
        let trx = dir.join("result.trx");
        let args = vec![
            "test".to_string(),
            project.display().to_string(),
            "--no-build".into(),
            "--nologo".into(),
            "--filter".into(),
            filter_for(&full),
            "--logger".into(),
            "trx;LogFileName=result.trx".into(),
            "--results-directory".into(),
            dir.display().to_string(),
        ];
        let env = self.env(&[(self.base_url_env.clone(), base_url.to_string())]);
        let started = std::time::Instant::now();
        let code = run_dotnet(&args, &self.cwd, &env, timeout, log).await?;
        let wall = started.elapsed().as_millis() as u64;
        let report = std::fs::read_to_string(&trx).ok();
        let _ = std::fs::remove_dir_all(&dir);
        if code.is_none() {
            return Ok(Outcome {
                status: TestStatus::TimedOut,
                duration_ms: wall,
                error: Some(format!(
                    "the test ran past the {}s limit (run.test_timeout_s) and was stopped",
                    timeout.as_secs()
                )),
            });
        }
        match report.as_deref().and_then(outcome_from_trx) {
            Some(o) => Ok(o),
            None => Ok(Outcome {
                status: TestStatus::Failed,
                duration_ms: wall,
                error: Some(format!(
                    "`dotnet test` reported no result for {full} (exit {}); last lines of its output:\n{}",
                    code.unwrap_or(-1),
                    tail(log, 15)
                )),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRX: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<TestRun id="1" name="x" xmlns="http://microsoft.com/schemas/VisualStudio/TeamTest/2010">
  <Results>
    <UnitTestResult executionId="a" testName="Quantities(1)" duration="00:00:01.2500000" outcome="Passed" />
    <UnitTestResult executionId="b" testName="Quantities(2)" duration="00:00:00.5000000" outcome="Failed">
      <Output>
        <ErrorInfo>
          <Message>Expected: "Paid"
  But was:  "Card declined" &amp; more</Message>
          <StackTrace>   at Shop.E2E.CheckoutTests.Quantities(Int32 n) in C:\e2e\CheckoutTests.cs:line 40
   at NUnit.Framework.Internal.Reflect.InvokeMethod()
   at more
   at evenmore</StackTrace>
        </ErrorInfo>
      </Output>
    </UnitTestResult>
  </Results>
</TestRun>"#;

    #[test]
    fn trx_outcomes() {
        let o = outcome_from_trx(TRX).unwrap();
        assert_eq!(o.status, TestStatus::Failed);
        assert_eq!(o.duration_ms, 1750);
        let e = o.error.unwrap();
        assert!(e.starts_with("Expected: \"Paid\"\n  But was:  \"Card declined\" & more\nat Shop.E2E.CheckoutTests.Quantities"), "{e}");
        assert_eq!(e.lines().count(), 5);

        let passed = TRX.replace("outcome=\"Failed\"", "outcome=\"Passed\"");
        let o = outcome_from_trx(&passed).unwrap();
        assert_eq!(o.status, TestStatus::Passed);
        assert_eq!(o.error, None);

        let skipped = r#"<TestRun><Results><UnitTestResult outcome="NotExecuted" duration="00:00:00" /></Results></TestRun>"#;
        assert_eq!(
            outcome_from_trx(skipped).unwrap().status,
            TestStatus::Skipped
        );
        assert!(outcome_from_trx("<TestRun><Results/></TestRun>").is_none());
    }

    #[test]
    fn filters_match_one_method() {
        assert_eq!(
            filter_for("Shop.E2E.CheckoutTests.GuestPaysWithCard"),
            r"FullyQualifiedName=Shop.E2E.CheckoutTests.GuestPaysWithCard|FullyQualifiedName~Shop.E2E.CheckoutTests.GuestPaysWithCard\("
        );
        assert_eq!(trx_duration("01:02:03.5"), 3_723_500);
    }

    #[test]
    fn finds_the_only_project() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Shop.E2E.csproj"), "<Project/>").unwrap();
        let r = DotnetTest::new(
            dir.path().to_path_buf(),
            None,
            "E2E_BASE_URL".into(),
            dir.path().join("tmp"),
        );
        assert!(r.project_file().unwrap().ends_with("Shop.E2E.csproj"));
        std::fs::write(dir.path().join("Other.csproj"), "<Project/>").unwrap();
        let err = r.project_file().unwrap_err().to_string();
        assert!(err.contains("several projects"), "{err}");
        assert!(err.contains("Other.csproj, Shop.E2E.csproj"), "{err}");
    }
}
