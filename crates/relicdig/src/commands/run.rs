// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `relicdig run`: run the suite with coverage, one test at a time per
//! stack, and write the results.
//!
//! For each test: open a gateway window, reset the backend counters, run that
//! single test against the gateway, wait for the settle window, snapshot the
//! counters, close the window and correlate.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rd_collect::{DotnetApp, LineHits, RawBackendCoverage, V8Script};
use rd_correlate::{correlate_blocks, correlate_frontend, correlate_lines, correlate_v8};
use rd_gateway::{Gateway, WindowData};
use rd_model::{
    BackendInfo, FileCoverage, Results, RunInfo, RunnerInfo, Telemetry, TestResult, TestStatus,
    Tier, Tool, Warning,
};
use rd_runner::{DotnetTest, Outcome, Playwright, Runner, RunnerError, TestCase};
use serde_json::json;
use time::format_description::well_known::Rfc3339;

use crate::cli::{FailOn, Global, RunArgs, RunModeArg};
use crate::exit::{Code, fail, not_yet};
use crate::output::{Out, Style};
use crate::project::{Project, ProjectScan};
use crate::stack::{self, DEV_SERVER, Stack};
use crate::store::{self, Header, RunStore};
use crate::{embedded, logging};

pub fn now_rfc3339() -> String {
    time::OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default()
}

fn path_key(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

/// Text and absolute path of every scanned file, read once.
struct Texts {
    by_id: HashMap<String, (PathBuf, String)>,
}

impl Texts {
    fn load(project: &Project, scan: &ProjectScan) -> Result<Texts> {
        let mut by_id = HashMap::new();
        for (_, f) in scan.all() {
            let abs = project.source_dir(&f.source)?.join(&f.path);
            let text = std::fs::read_to_string(&abs)
                .with_context(|| format!("cannot read {}", abs.display()))?;
            by_id.insert(f.id.clone(), (abs, text));
        }
        Ok(Texts { by_id })
    }
}

/// Apply CLI flags over the config and refuse what later milestones deliver.
fn apply_overrides(project: &mut Project, args: &RunArgs) -> Result<()> {
    if let Some(w) = args.workers {
        if w == 0 {
            return Err(fail(Code::Usage, "--workers must be at least 1"));
        }
        project.cfg.run.workers = w;
    }
    if project.cfg.run.workers > 1 {
        return Err(not_yet("parallel stacks (workers > 1)", "M7 (scale)"));
    }
    if matches!(args.mode, Some(RunModeArg::Fixture))
        || project.cfg.run.mode == rd_config::RunMode::Fixture
    {
        return Err(not_yet("fixture mode", "M7 (scale)"));
    }
    if args.repeat.is_some_and(|r| r > 1) {
        return Err(not_yet("--repeat", "M7 (scale)"));
    }
    if !args.refs.is_empty() {
        return Err(not_yet("--ref", "M6 (cloud Git)"));
    }
    if let Some(s) = args.settle_ms {
        project.cfg.run.settle_ms = s;
        project.cfg.run.max_settle_ms = project.cfg.run.max_settle_ms.max(s);
    }
    Ok(())
}

/// Wait `settle_ms`, then while a backend request is in flight or the gateway
/// saw anything in the last `settle_ms`, capped at `max_settle_ms`.
async fn settle(gw: &Gateway, settle_ms: u64, max_settle_ms: u64) -> (u64, bool) {
    let start = Instant::now();
    let settle = Duration::from_millis(settle_ms);
    let max = Duration::from_millis(max_settle_ms.max(settle_ms));
    tokio::time::sleep(settle).await;
    loop {
        let a = gw.activity();
        if a.inflight == 0 && a.last_activity.elapsed() >= settle {
            return (start.elapsed().as_millis() as u64, false);
        }
        if start.elapsed() >= max {
            return (start.elapsed().as_millis() as u64, true);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn correlate(
    scan: &ProjectScan,
    texts: &Texts,
    window: &WindowData,
    backend: &[(String, RawBackendCoverage)],
    warnings: &mut BTreeMap<(String, String), String>,
) -> BTreeMap<String, FileCoverage> {
    let mut cov = BTreeMap::new();
    let hits: HashSet<&str> = window.hits.iter().map(String::as_str).collect();
    for f in &scan.frontend {
        let c = correlate_frontend(f, &hits);
        if !c.is_empty() {
            cov.insert(f.id.clone(), c);
        }
    }
    for (name, files) in &scan.backends {
        let Some((_, raw)) = backend.iter().find(|(n, _)| n == name) else {
            continue;
        };
        match raw {
            RawBackendCoverage::V8 { scripts } => {
                let by_path: HashMap<String, &V8Script> = scripts
                    .iter()
                    .filter_map(|s| s.path.as_ref().map(|p| (path_key(p), s)))
                    .collect();
                for f in files {
                    let Some((abs, text)) = texts.by_id.get(&f.id) else {
                        continue;
                    };
                    let Some(script) = by_path.get(&path_key(abs)) else {
                        continue;
                    };
                    match correlate_v8(f, text, &script.source, &script.functions) {
                        Ok(c) if !c.is_empty() => {
                            cov.insert(f.id.clone(), c);
                        }
                        Ok(_) => {}
                        Err(e) => {
                            warnings
                                .insert(("source_mismatch".into(), f.path.clone()), e.to_string());
                        }
                    }
                }
            }
            RawBackendCoverage::Blocks { files: hit_files } => {
                let by_path: HashMap<String, HashSet<&str>> = hit_files
                    .iter()
                    .map(|h| {
                        (
                            path_key(&h.path),
                            h.blocks.iter().map(String::as_str).collect(),
                        )
                    })
                    .collect();
                for f in files {
                    let Some((abs, _)) = texts.by_id.get(&f.id) else {
                        continue;
                    };
                    if let Some(hits) = by_path.get(&path_key(abs)) {
                        let c = correlate_blocks(f, hits);
                        if !c.is_empty() {
                            cov.insert(f.id.clone(), c);
                        }
                    }
                }
            }
            RawBackendCoverage::Lines { files: line_files } => {
                let by_path: HashMap<String, &LineHits> =
                    line_files.iter().map(|h| (path_key(&h.path), h)).collect();
                for f in files {
                    let Some((abs, _)) = texts.by_id.get(&f.id) else {
                        continue;
                    };
                    if let Some(h) = by_path.get(&path_key(abs)) {
                        let c = correlate_lines(f, &h.executed, &h.executable);
                        if !c.is_empty() {
                            cov.insert(f.id.clone(), c);
                        }
                    }
                }
            }
        }
    }
    cov
}

fn tier_blocks(scan: &ProjectScan, cov: &BTreeMap<String, FileCoverage>) -> (usize, usize) {
    let fe_ids: HashSet<&str> = scan.frontend.iter().map(|f| f.id.as_str()).collect();
    let mut fe = 0;
    let mut be = 0;
    for (id, c) in cov {
        if fe_ids.contains(id.as_str()) {
            fe += c.blocks.len();
        } else {
            be += c.blocks.len();
        }
    }
    (fe, be)
}

fn mark(out: &Out, status: TestStatus) -> String {
    match status {
        TestStatus::Passed => out.paint(Style::Green, "✓ passed "),
        TestStatus::Failed => out.paint(Style::Red, "✗ failed "),
        TestStatus::TimedOut => out.paint(Style::Red, "✗ timeout"),
        TestStatus::Skipped => out.paint(Style::Dim, "- skipped"),
        TestStatus::InfraError => out.paint(Style::Yellow, "! infra  "),
    }
}

fn percent(reached: usize, total: usize) -> f64 {
    if total == 0 {
        100.0
    } else {
        reached as f64 * 100.0 / total as f64
    }
}

struct Ctx<'a> {
    out: &'a Out,
    project: &'a Project,
    scan: &'a ProjectScan,
    texts: &'a Texts,
    store: &'a RunStore,
    runner: &'a dyn Runner,
    args: &'a RunArgs,
    fe_total: usize,
    be_total: usize,
    title_width: usize,
}

/// What happened to one test, plus whether the backend crashed during it.
struct TestRun {
    result: TestResult,
    crashed: Vec<String>,
    collector_failed: bool,
}

async fn run_one(
    cx: &Ctx<'_>,
    stack: &mut Stack,
    test: &TestCase,
    warnings: &mut BTreeMap<(String, String), String>,
) -> Result<TestRun> {
    let cfg = &cx.project.cfg;
    let logs = cx.store.logs();
    let trace_id = stack.gateway.open_window(&test.id);
    let mut infra: Option<String> = None;
    if let Err((name, e)) = stack.reset().await {
        infra = Some(format!(
            "could not reset backend `{name}` before the test: {e}"
        ));
    }
    let outcome = if infra.is_none() {
        cx.runner
            .run_one(
                test,
                &stack.gateway.url(),
                Duration::from_secs(cfg.run.test_timeout_s),
                &logs.join(format!("runner-{}.log", test.id)),
            )
            .await
            .map_err(|e| fail(Code::Environment, e.to_string()))?
    } else {
        Outcome {
            status: TestStatus::InfraError,
            duration_ms: 0,
            error: None,
        }
    };
    let (settled_ms, settle_capped) =
        settle(&stack.gateway, cfg.run.settle_ms, cfg.run.max_settle_ms).await;
    let snapshot = if infra.is_none() {
        match stack.snapshot().await {
            Ok(s) => s,
            Err((name, e)) => {
                infra = Some(format!(
                    "could not read coverage from backend `{name}`: {e}"
                ));
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    let window = stack.gateway.close_window();
    let crashed = stack.crashed();

    let mut status = outcome.status;
    let mut error = outcome.error;
    let collector_failed = infra.is_some() || !crashed.is_empty();
    if collector_failed {
        status = TestStatus::InfraError;
        let mut msg = String::new();
        for name in &crashed {
            let log = stack.log_of(name);
            let what = if name == DEV_SERVER {
                "the frontend dev server".to_string()
            } else {
                format!("backend `{name}`")
            };
            msg.push_str(&format!(
                "{what} exited during the test; last lines of its log:\n{}\n",
                rd_collect::log_tail(&log, 50)
            ));
        }
        if let Some(i) = infra {
            msg.push_str(&i);
        }
        error = Some(msg.trim_end().to_string());
    }

    if cx.args.keep_raw {
        let raw_dir = cx.store.dir.join("raw");
        let _ = std::fs::create_dir_all(&raw_dir);
        let raw = json!({ "test": test, "hits": window.hits, "backend": snapshot });
        let _ = std::fs::write(
            raw_dir.join(format!("{}.json", test.id)),
            serde_json::to_vec_pretty(&raw).unwrap_or_default(),
        );
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs.join("gateway.log"))
    {
        for r in &window.requests {
            let _ = writeln!(
                f,
                "{} {} {} {} {}ms backend={} traceparent={}",
                test.id, r.method, r.path, r.status, r.ms, r.backend, r.traceparent
            );
        }
        let _ = writeln!(f, "{} browser blocks hit: {}", test.id, window.hits.len());
    }

    let coverage = correlate(cx.scan, cx.texts, &window, &snapshot, warnings);
    Ok(TestRun {
        result: TestResult {
            id: test.id.clone(),
            title: test.title.clone(),
            file: test.file.clone(),
            line: test.line,
            project: test.project.clone(),
            status,
            duration_ms: outcome.duration_ms,
            settled_ms,
            settle_capped,
            error,
            trace_id,
            worker: stack.worker,
            repeat: None,
            requests: window.requests,
            coverage,
        },
        crashed,
        collector_failed,
    })
}

fn print_result(cx: &Ctx<'_>, t: &TestResult) {
    let (fe, be) = tier_blocks(cx.scan, &t.coverage);
    let reqs = t.requests.len();
    cx.out.event(
        "test_finished",
        json!({
            "id": t.id, "title": t.title, "status": t.status.as_str(), "duration_ms": t.duration_ms,
            "settled_ms": t.settled_ms, "frontend_blocks": fe, "backend_blocks": be, "requests": reqs,
            "worker": t.worker, "error": t.error,
        }),
    );
    let w = cx.title_width;
    cx.out.line(&format!(
        "  {} {:<w$}  {:>6} ms  fe {:>2}/{}  be {:>2}/{}  {} req",
        mark(cx.out, t.status),
        t.title,
        t.duration_ms,
        fe,
        cx.fe_total,
        be,
        cx.be_total,
        reqs
    ));
    if t.status.is_failure() {
        if let Some(e) = &t.error {
            for l in e.lines().filter(|l| !l.trim().is_empty()).take(3) {
                cx.out
                    .line(&format!("      {}", cx.out.paint(Style::Dim, l.trim())));
            }
        }
    }
    if t.settle_capped {
        cx.out.detail(&format!(
            "      settle window hit the {} ms cap",
            cx.project.cfg.run.max_settle_ms
        ));
    }
}

/// `run --suggest`: ask for missing tests. Never fails the run.
async fn suggest_after_run(project: &Project, store: &RunStore, results: &Results, out: &Out) {
    let Some(settings) = &project.cfg.ai else {
        out.warn("suggestions skipped: the config has no `ai` block (see docs/configuration.md); the run result is unchanged");
        return;
    };
    let step = crate::commands::suggest::Step {
        out,
        store,
        results,
        settings,
        e2e_root: project.e2e_root().ok(),
        base_url_env: Some(project.cfg.e2e.base_url_env.clone()),
        dry_run: false,
    };
    match crate::commands::suggest::step(&step).await {
        Ok(crate::commands::suggest::Done::Written(file)) => {
            if let Some(f) = &file.error {
                let verb = if f.kind == "key_missing" {
                    "skipped"
                } else {
                    "failed"
                };
                out.warn(&format!(
                    "suggestions {verb}: {}; the run result is unchanged",
                    crate::commands::suggest::failure_line(f)
                ));
            }
        }
        Ok(crate::commands::suggest::Done::DryRun(_)) => {}
        Err(e) => out.warn(&format!(
            "suggestions failed: {e:#}; the run result is unchanged"
        )),
    }
}

/// Build the instrumented copy of every .NET backend (docs/decisions/0010).
async fn build_dotnet(
    project: &Project,
    scan: &ProjectScan,
    texts: &Texts,
    store: &RunStore,
    agents: &std::path::Path,
    out: &Out,
) -> Result<Vec<DotnetApp>> {
    let mut apps = Vec::new();
    for b in &project.cfg.backends {
        if b.runtime != rd_config::Runtime::Dotnet {
            continue;
        }
        let Some(entry) = &b.entry else { continue };
        let entry = rd_config::normalize(&project.source_dir(&b.source)?.join(entry));
        if !entry.is_file() {
            return Err(fail(
                Code::Usage,
                format!(
                    "backend `{}`: the project {} does not exist",
                    b.name,
                    entry.display()
                ),
            ));
        }
        let files: Vec<rd_collect::dotnet::SourceFile<'_>> = scan
            .backends
            .iter()
            .filter(|(name, _)| name == &b.name)
            .flat_map(|(_, files)| files)
            .filter(|f| f.lang == rd_scan::Lang::CSharp)
            .filter_map(|f| {
                let (abs, text) = texts.by_id.get(&f.id)?;
                Some(rd_collect::dotnet::SourceFile {
                    path: abs.clone(),
                    text: text.as_str(),
                    scan: f,
                })
            })
            .collect();
        let blocks: usize = files.iter().map(|f| f.scan.blocks.len()).sum();
        out.line(&format!(
            "      building backend {} (dotnet): {}, {} with probes",
            b.name,
            super::count(files.len(), "C# file"),
            super::count(blocks, "block")
        ));
        let started = Instant::now();
        let input = rd_collect::dotnet::BuildInput {
            name: b.name.clone(),
            entry,
            files,
            work_dir: project.out_dir.join("dotnet").join(&b.name),
            exclude_dir: project.out_dir.clone(),
            agents_dir: agents.to_path_buf(),
            log: store.logs().join(format!("build-{}.log", b.name)),
            env: b
                .env
                .iter()
                .map(|(k, v)| (k.clone(), rd_config::fill_runtime(v, None, 0)))
                .collect(),
            timeout: Duration::from_secs(900),
        };
        let app = rd_collect::dotnet::build::build(&input)
            .await
            .map_err(|e| {
                let code = match e {
                    rd_collect::CollectError::ToolMissing(_) => Code::Environment,
                    _ => Code::Collector,
                };
                fail(code, format!("backend `{}`: {e}", b.name))
            })?;
        let mut note = format!("      built in {:.1} s", started.elapsed().as_secs_f64());
        if app.passes > 1 {
            note.push_str(&format!(" ({} passes)", app.passes));
        }
        if !app.unprobed.is_empty() {
            note.push_str(&format!(
                "; {} without a probe count as run when their enclosing block runs",
                super::count(app.unprobed.len(), "block")
            ));
        }
        out.line(&note);
        out.event(
            "dotnet_built",
            json!({ "backend": b.name, "dll": app.dll.display().to_string(), "passes": app.passes, "unprobed": app.unprobed }),
        );
        apps.push(app);
    }
    Ok(apps)
}

/// `serve`'s one "test": everything done in the browser until Enter or Ctrl+C.
struct Manual;

fn manual_case() -> TestCase {
    TestCase {
        id: rd_model::test_id("manual", "", "manual session"),
        project: "manual".into(),
        file: String::new(),
        line: 0,
        column: 0,
        title: "manual session".into(),
    }
}

#[async_trait::async_trait]
impl Runner for Manual {
    fn name(&self) -> &'static str {
        "manual"
    }

    fn version(&self) -> Option<String> {
        None
    }

    async fn list(&self, _log: &std::path::Path) -> Result<Vec<TestCase>, RunnerError> {
        Ok(vec![manual_case()])
    }

    async fn run_one(
        &self,
        _test: &TestCase,
        _base_url: &str,
        _timeout: Duration,
        _log: &std::path::Path,
    ) -> Result<Outcome, RunnerError> {
        use tokio::io::AsyncBufReadExt as _;
        let started = Instant::now();
        let enter = async {
            let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
            // A closed stdin (CI, `< /dev/null`) never stops the session; Ctrl+C does.
            if let Ok(Some(_)) = lines.next_line().await {
                return;
            }
            std::future::pending::<()>().await;
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = enter => {}
        }
        Ok(Outcome {
            status: TestStatus::Passed,
            duration_ms: started.elapsed().as_millis() as u64,
            error: None,
        })
    }
}

/// `relicdig serve`: one stack, no runner; everything done in the browser
/// until Enter or Ctrl+C is recorded as one "manual session".
pub async fn serve(global: &Global, out: &Out) -> Result<Code> {
    let args = RunArgs {
        filter: None,
        workers: Some(1),
        mode: None,
        refs: Vec::new(),
        open: false,
        fail_on: vec![FailOn::Tests],
        min_frontend_blocks: None,
        min_backend_blocks: None,
        settle_ms: None,
        keep_raw: false,
        no_report: false,
        redact_source: false,
        repeat: None,
        yes: false,
        suggest: false,
    };
    run_mode(global, &args, out, true).await
}

pub async fn run(global: &Global, args: &RunArgs, out: &Out) -> Result<Code> {
    run_mode(global, args, out, false).await
}

#[allow(clippy::too_many_lines)]
async fn run_mode(global: &Global, args: &RunArgs, out: &Out, manual: bool) -> Result<Code> {
    let t0 = Instant::now();
    let started_at = now_rfc3339();
    let stages = if args.suggest { 6 } else { 5 };
    out.stage(1, stages, "Loading config");
    let mut project = Project::load(global)?;
    apply_overrides(&mut project, args)?;
    stack::check_supported(&project)?;
    out.line(&format!(
        "      {} ({}), project {}",
        project.cfg.file.display(),
        project.cfg.format,
        project.cfg.project
    ));
    for s in project.source_infos() {
        out.event(
            "source_resolved",
            serde_json::to_value(&s).unwrap_or_default(),
        );
    }

    out.stage(2, stages, "Scanning code");
    let scan = project.scan()?;
    let (fe_total, be_total) = (scan.frontend_blocks(), scan.backend_blocks());
    out.line(&format!(
        "      {} ({}), {} ({})",
        super::count(scan.frontend.len(), "frontend file"),
        super::count(fe_total, "block"),
        super::count(scan.backend_files(), "backend file"),
        super::count(be_total, "block")
    ));
    out.event("scan_done", json!({ "frontend": { "files": scan.frontend.len(), "blocks": fe_total }, "backend": { "files": scan.backend_files(), "blocks": be_total } }));
    let texts = Texts::load(&project, &scan)?;

    let run_id = rd_model::new_run_id(time::OffsetDateTime::now_utc());
    let store = RunStore::create(&project.out_dir, &run_id)?;
    logging::set_run_log(&store.logs().join("relicdig.log"));
    let mut header = Header {
        results: Results {
            schema_version: rd_model::SCHEMA_VERSION,
            tool: Tool::default(),
            run: RunInfo {
                id: run_id.clone(),
                project: project.cfg.project.clone(),
                started_at,
                finished_at: None,
                wall_ms: 0,
                workers: project.cfg.run.workers,
                mode: if manual {
                    "manual".into()
                } else {
                    project.cfg.run.mode.as_str().into()
                },
                config_sha256: project.cfg.sha256.clone(),
                interrupted: false,
                runner: None,
                frontend_mode: project
                    .cfg
                    .frontend
                    .as_ref()
                    .map(|f| f.mode.as_str().into()),
                backends: project
                    .cfg
                    .backends
                    .iter()
                    .map(|b| BackendInfo {
                        name: b.name.clone(),
                        runtime: b.runtime.as_str().into(),
                    })
                    .collect(),
                max_settle_ms: Some(project.cfg.run.max_settle_ms),
                telemetry: None,
            },
            sources: project.source_infos(),
            files: scan.records(),
            tests: Vec::new(),
            warnings: Vec::new(),
        },
        order: Vec::new(),
    };
    store.write_header(&header)?;
    out.event("run_started", json!({ "run_id": run_id, "project": project.cfg.project, "dir": store.dir.display().to_string() }));

    out.stage(3, stages, "Starting stack");
    let e2e_root = project.e2e_root()?;
    if let Some(install) = project.cfg.e2e.install.as_ref().filter(|_| !manual) {
        out.line(&format!("      installing test dependencies: {install}"));
        let log = store.logs().join("install.log");
        let mut p = rd_collect::proc::Proc::spawn(
            rd_collect::proc::Program::Shell(install),
            &e2e_root,
            &[],
            &log,
        )
        .map_err(|e| fail(Code::Environment, format!("cannot run `{install}`: {e}")))?;
        loop {
            if let Some(status) = p.exited() {
                if status != "0" {
                    return Err(fail(
                        Code::Environment,
                        format!("`{install}` failed (exit {status}); see {}", log.display()),
                    ));
                }
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let agents = embedded::agents_dir()?;
    let dotnet = build_dotnet(&project, &scan, &texts, &store, &agents, out).await?;
    let docker =
        crate::docker::DockerRun::prepare(&project, &scan, &run_id, &store.dir, &agents, out)
            .await?;
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let originals = Arc::new(rd_gateway::Originals::new(
        scan.frontend
            .iter()
            .filter_map(|f| {
                let (abs, text) = texts.by_id.get(&f.id)?;
                Some((abs.clone(), f.clone(), text.clone()))
            })
            .collect(),
    ));
    let mut stack = Stack::start(
        &project,
        0,
        &store.logs(),
        &agents,
        &nonce,
        &dotnet,
        &originals,
        docker.as_ref(),
    )
    .await?;
    if let Some(d) = &stack.docker {
        out.line(&format!(
            "      docker compose project {} (override {})",
            d.project,
            d.override_file.display()
        ));
    }
    if let Some(d) = &stack.dev_server {
        out.line(&format!(
            "      frontend dev server (log {})",
            d.log_path.display()
        ));
    }
    for b in &stack.backends {
        out.line(&format!(
            "      backend {} ({}) on 127.0.0.1:{}",
            b.name,
            b.runtime.as_str(),
            b.ctx.app_port
        ));
    }
    out.line(&format!("      gateway {}", stack.gateway.url()));
    out.event(
        "stack_ready",
        json!({ "worker": 0, "gateway": stack.gateway.url(), "backends": stack.backends.iter().map(|b| json!({ "name": b.name, "port": b.ctx.app_port })).collect::<Vec<_>>() }),
    );

    let runner: Box<dyn Runner> = match project.cfg.e2e.runner {
        _ if manual => Box::new(Manual),
        rd_config::RunnerKind::Dotnet => Box::new(DotnetTest::new(
            e2e_root,
            project.cfg.e2e.project.clone(),
            project.cfg.e2e.base_url_env.clone(),
            store.dir.join("tmp"),
        )),
        _ => Box::new(Playwright {
            cwd: e2e_root,
            command: project.cfg.e2e.command.clone(),
            project: project.cfg.e2e.project.clone(),
            base_url_env: project.cfg.e2e.base_url_env.clone(),
            env: Vec::new(),
            tmp_dir: store.dir.join("tmp"),
            version: Default::default(),
        }),
    };

    out.stage(
        4,
        stages,
        if manual { "Recording" } else { "Running tests" },
    );
    let listed = match runner.list(&store.logs().join("runner-list.log")).await {
        Ok(t) => t,
        Err(e) => {
            stack.stop().await;
            return Err(fail(Code::Environment, e.to_string()));
        }
    };
    header.results.run.runner = Some(RunnerInfo {
        name: runner.name().into(),
        version: runner.version(),
    });
    let tests: Vec<TestCase> = match &args.filter {
        Some(f) => listed
            .into_iter()
            .filter(|t| t.title.contains(f.as_str()))
            .collect(),
        None => listed,
    };
    if tests.is_empty() {
        out.warn("no tests to run");
    }
    let cx = Ctx {
        out,
        project: &project,
        scan: &scan,
        texts: &texts,
        store: &store,
        runner: runner.as_ref(),
        args,
        fe_total,
        be_total,
        title_width: tests
            .iter()
            .map(|t| t.title.chars().count())
            .max()
            .unwrap_or(0)
            .min(60),
    };

    let mut warnings: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut unprobed: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for u in dotnet.iter().flat_map(|a| &a.unprobed) {
        let (file, block) = u.split_once(": ").unwrap_or((u.as_str(), ""));
        unprobed.entry(file).or_default().push(block);
    }
    for (file, blocks) in unprobed {
        let names: Vec<String> = blocks.iter().map(|b| format!("`{b}`")).collect();
        warnings.insert(
            ("not_probed".into(), file.to_string()),
            format!("{} could not take a probe: the C# compiler refused it (a lambda used as an expression tree, for example). Each counts as run when its enclosing block runs", names.join(", ")),
        );
    }
    let mut collector_failed = false;
    let mut interrupted = false;
    let mut worker_stopped: Option<String> = None;
    let mut crashes = 0u32;
    let startup_ms = t0.elapsed().as_millis() as u64;
    // In `serve`, Ctrl+C ends the session normally rather than interrupting.
    let ctrl_c = async {
        if manual {
            std::future::pending::<()>().await;
        }
        let _ = tokio::signal::ctrl_c().await;
    };
    tokio::pin!(ctrl_c);
    if manual {
        out.line(&format!(
            "      open {} in a browser; everything you do is recorded",
            stack.gateway.url()
        ));
        out.line("      press Enter (or Ctrl+C) to stop and write the report");
    }

    for test in &tests {
        if let Some(reason) = &worker_stopped {
            let t = TestResult {
                id: test.id.clone(),
                title: test.title.clone(),
                file: test.file.clone(),
                line: test.line,
                project: test.project.clone(),
                status: TestStatus::InfraError,
                duration_ms: 0,
                settled_ms: 0,
                settle_capped: false,
                error: Some(format!("not run: {reason}")),
                trace_id: String::new(),
                worker: 0,
                repeat: None,
                requests: Vec::new(),
                coverage: BTreeMap::new(),
            };
            header.order.push(store.write_test(&t)?);
            print_result(&cx, &t);
            continue;
        }
        out.event("test_started", json!({ "id": test.id, "title": test.title, "file": test.file, "line": test.line, "worker": 0 }));
        let run = tokio::select! {
            biased;
            _ = &mut ctrl_c => {
                interrupted = true;
                break;
            }
            r = run_one(&cx, &mut stack, test, &mut warnings) => r,
        };
        let run = match run {
            Ok(r) => r,
            Err(e) => {
                stack.stop().await;
                return Err(e);
            }
        };
        collector_failed |= run.collector_failed;
        header.order.push(store.write_test(&run.result)?);
        store.write_header(&header)?;
        print_result(&cx, &run.result);

        crashes += run.crashed.len() as u32;
        for name in &run.crashed {
            let what = if name == DEV_SERVER {
                "the frontend dev server".to_string()
            } else {
                format!("backend `{name}`")
            };
            if stack.note_crash(name) >= 2 {
                worker_stopped = Some(format!("{what} crashed twice; this worker stopped"));
                break;
            }
            out.warn(&format!("{what} crashed; restarting it once"));
            if let Err(e) = stack.restart(name).await {
                worker_stopped = Some(format!("{what} could not be restarted: {e:#}"));
                break;
            }
        }
    }
    let between = stack.gateway.between_tests_hits();
    let late = stack.gateway.late_requests();
    let gw_warnings = stack.gateway.warnings();
    if let Some(n) = stack.docker.as_ref().and_then(|d| d.keep_notice()) {
        out.line(&format!("      {n}"));
    }
    stack.stop().await;

    out.stage(5, stages, "Writing results");
    if between > 0 {
        warnings.insert(
            ("hits_between_tests".into(), String::new()),
            format!(
                "{between} browser block hits arrived with no test window open and were dropped"
            ),
        );
    }
    if late > 0 {
        warnings.insert(
            ("late_requests".into(), String::new()),
            format!("{late} backend requests finished after their test's settle window closed and were not attributed (raise run.max_settle_ms if this is expected)"),
        );
    }
    for w in gw_warnings {
        warnings.insert((w.code, w.file), w.message);
    }
    header.results.warnings = warnings
        .into_iter()
        .map(|((code, file), message)| Warning {
            code,
            file: (!file.is_empty()).then_some(file),
            message,
        })
        .collect();
    header.results.run.finished_at = Some(now_rfc3339());
    header.results.run.wall_ms = t0.elapsed().as_millis() as u64;
    header.results.run.interrupted = interrupted;
    header.results.run.telemetry = Some(Telemetry {
        hits_between_tests: between as u64,
        late_requests: late as u64,
        backend_crashes: crashes,
        startup_ms,
    });
    store.write_header(&header)?;
    let results = store.assemble()?;
    let results_path = store.write_results(&results)?;
    store::mark_latest(&project.out_dir, &run_id)?;
    store::update_history(&project.out_dir, &results)?;
    if args.suggest {
        out.stage(6, stages, "Suggesting tests");
        suggest_after_run(&project, &store, &results, out).await;
    }
    let html = crate::commands::report::after_run(
        &project,
        &store,
        &results,
        args.redact_source,
        args.no_report,
        out,
    )?;

    // Summary and exit code.
    let passed = results
        .tests
        .iter()
        .filter(|t| t.status == TestStatus::Passed)
        .count();
    let failed = results
        .tests
        .iter()
        .filter(|t| t.status.is_failure())
        .count();
    let (fe_reached, fe_all) = results.tier_block_totals(Tier::Frontend);
    let (be_reached, be_all) = results.tier_block_totals(Tier::Backend);
    let fail_on_tests = args.fail_on.contains(&FailOn::Tests);
    let fail_on_threshold = args.fail_on.contains(&FailOn::Threshold);
    let min_fe = args
        .min_frontend_blocks
        .or(project.cfg.thresholds.frontend_blocks);
    let min_be = args
        .min_backend_blocks
        .or(project.cfg.thresholds.backend_blocks);
    let mut threshold_msgs = Vec::new();
    if let Some(m) = min_fe {
        let p = percent(fe_reached, fe_all);
        if p + 1e-9 < m {
            threshold_msgs.push(format!("frontend blocks {p:.1}% < {m}%"));
        }
    }
    if let Some(m) = min_be {
        let p = percent(be_reached, be_all);
        if p + 1e-9 < m {
            threshold_msgs.push(format!("backend blocks {p:.1}% < {m}%"));
        }
    }
    let code = if interrupted {
        Code::Interrupted
    } else if collector_failed {
        Code::Collector
    } else if fail_on_tests
        && results
            .tests
            .iter()
            .any(|t| matches!(t.status, TestStatus::Failed | TestStatus::TimedOut))
    {
        Code::TestsFailed
    } else if fail_on_threshold && !threshold_msgs.is_empty() {
        Code::Threshold
    } else {
        Code::Success
    };
    let summary = format!(
        "{} · {passed} passed · {failed} failed · frontend {fe_reached}/{fe_all} blocks · backend {be_reached}/{be_all} blocks · {:.1} s",
        super::count(results.tests.len(), "test"),
        t0.elapsed().as_secs_f64()
    );
    out.event(
        "run_finished",
        json!({
            "run_id": run_id, "exit_code": code.as_i32(), "tests": results.tests.len(), "passed": passed, "failed": failed,
            "frontend_blocks": { "reached": fe_reached, "total": fe_all }, "backend_blocks": { "reached": be_reached, "total": be_all },
            "thresholds_failed": threshold_msgs, "results": results_path.display().to_string(), "interrupted": interrupted,
        }),
    );
    out.result(&out.paint(Style::Bold, &summary));
    for m in &threshold_msgs {
        out.warn(&format!("threshold not met: {m}"));
    }
    out.line(&format!("      results: {}", results_path.display()));
    if let Some(h) = &html {
        out.line(&format!("      report:  {}", h.display()));
        if args.open && std::env::var_os("CI").is_none() {
            crate::commands::report::open(h);
        }
    }
    if interrupted {
        out.warn("interrupted; results so far were kept");
    }
    Ok(code)
}
