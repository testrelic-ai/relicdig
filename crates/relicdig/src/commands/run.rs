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
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rd_collect::{DotnetApp, LineHits, RawBackendCoverage, ScriptMap, ScriptStats, V8Script};
use rd_correlate::{
    MapRemap, Painting, RemapError, correlate_blocks, correlate_frontend, correlate_lines,
    correlate_mapped, correlate_v8,
};
use rd_gateway::{Gateway, WindowData};
use rd_model::{
    BackendInfo, FileCoverage, Results, RunInfo, RunnerInfo, Telemetry, TestResult, TestStatus,
    Tier, Tool, Warning,
};
use rd_runner::{DotnetTest, Outcome, Playwright, Runner, RunnerError, TestCase};
use serde_json::json;
use time::format_description::well_known::Rfc3339;

use crate::cli::{FailOn, Global, RunArgs, RunModeArg};
use crate::exit::{Code, fail};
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

/// Apply CLI flags over the config and check they fit together.
fn apply_overrides(project: &mut Project, args: &RunArgs, manual: bool) -> Result<()> {
    if let Some(w) = args.workers {
        project.cfg.run.workers = w;
    }
    if project.cfg.run.workers == 0 {
        return Err(fail(Code::Usage, "--workers must be at least 1"));
    }
    if let Some(m) = args.mode {
        project.cfg.run.mode = match m {
            RunModeArg::Spawn => rd_config::RunMode::Spawn,
            RunModeArg::Fixture => rd_config::RunMode::Fixture,
        };
    }
    if manual {
        project.cfg.run.workers = 1;
        project.cfg.run.mode = rd_config::RunMode::Spawn;
    }
    if args.repeat == Some(0) {
        return Err(fail(Code::Usage, "--repeat must be at least 1"));
    }
    if project.cfg.run.mode == rd_config::RunMode::Fixture
        && project.cfg.e2e.runner != rd_config::RunnerKind::Playwright
    {
        return Err(fail(
            Code::Usage,
            "fixture mode needs the Playwright runner (`e2e.runner: playwright`)",
        ));
    }
    if project.cfg.run.workers > 1 {
        for b in &project.cfg.backends {
            if b.port.is_some() {
                return Err(fail(
                    Code::Usage,
                    format!(
                        "backend `{}` has a fixed `port`, but each of the {} workers needs its own: remove `port` and use ${{PORT}}",
                        b.name, project.cfg.run.workers
                    ),
                ));
            }
        }
        if let Some(start) = project
            .cfg
            .frontend
            .as_ref()
            .and_then(|f| f.proxy.as_ref())
            .and_then(|p| p.start.as_deref())
        {
            if !start.contains("${PORT}") {
                return Err(fail(
                    Code::Usage,
                    "`frontend.proxy.start` has no ${PORT}, but each worker starts its own dev server: put ${PORT} in the command and in `upstream`",
                ));
            }
        }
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

/// Remaps of bundled scripts, built once per (script map, file) for the run:
/// keyed by the map's key (its file, or an inline map's script URL) and the
/// file ID, with the map's stamp. A newer version of a map replaces the
/// older entry, so a long session that rewrites its maps does not grow it.
type RemapCache = Mutex<HashMap<(String, String), (u64, Result<Arc<MapRemap>, RemapError>)>>;

/// The remap of `f` (its text `text`) in `script` through `map`: from the
/// cache, else built outside the lock (other workers keep going) and added.
fn cached_remap(
    remaps: &RemapCache,
    map: &ScriptMap,
    script: &V8Script,
    f: &rd_scan::ScannedFile,
    idx: &[usize],
    text: &str,
) -> Result<Arc<MapRemap>, RemapError> {
    let lock = || match remaps.lock() {
        Ok(c) => c,
        Err(p) => p.into_inner(),
    };
    let key = (map.key.clone(), f.id.clone());
    let hit = lock()
        .get(&key)
        .filter(|(stamp, _)| *stamp == map.stamp)
        .map(|(_, r)| r.clone());
    if let Some(r) = hit {
        return r;
    }
    let r = MapRemap::new(&script.source, &map.map, idx, text).map(Arc::new);
    lock().insert(key, (map.stamp, r.clone()));
    r
}

/// What correlating one test needs to note for the whole run.
struct Notes<'a> {
    warnings: &'a mut BTreeMap<(String, String), String>,
    /// Backends whose V8 scripts matched a scanned file.
    measured: &'a mut HashSet<String>,
}

/// Coverage of one backend's files from its V8 scripts: a script that is a
/// scanned file (today's path, with an inline map for TypeScript loaders),
/// and bundles whose source map names scanned files (Next.js chunks,
/// webpack `eval` modules). A file in several bundles gets the union.
fn correlate_v8_backend(
    name: &str,
    files: &[rd_scan::ScannedFile],
    texts: &Texts,
    scripts: &[V8Script],
    remaps: &RemapCache,
    cov: &mut BTreeMap<String, FileCoverage>,
    notes: &mut Notes<'_>,
) {
    let by_path: HashMap<String, &V8Script> = scripts
        .iter()
        .filter_map(|s| s.path.as_ref().map(|p| (path_key(p), s)))
        .collect();
    let mut by_key: HashMap<String, &rd_scan::ScannedFile> = HashMap::new();
    for f in files {
        let Some((abs, text)) = texts.by_id.get(&f.id) else {
            continue;
        };
        by_key.insert(path_key(abs), f);
        let Some(script) = by_path.get(&path_key(abs)) else {
            continue;
        };
        notes.measured.insert(name.to_string());
        match correlate_v8(f, text, &script.source, &script.functions) {
            Ok(c) if !c.is_empty() => {
                cov.insert(f.id.clone(), c);
            }
            Ok(_) => {}
            Err(e) => {
                notes
                    .warnings
                    .insert(("source_mismatch".into(), f.path.clone()), e.to_string());
            }
        }
    }
    let mut bundled: BTreeMap<String, FileCoverage> = BTreeMap::new();
    for script in scripts {
        let Some(map) = &script.map else { continue };
        let targets: Vec<(&rd_scan::ScannedFile, Vec<usize>)> = map
            .by_file()
            .into_iter()
            .filter_map(|(p, idx)| by_key.get(&path_key(p)).map(|f| (*f, idx)))
            .collect();
        if targets.is_empty() {
            continue;
        }
        notes.measured.insert(name.to_string());
        // One painting per script, for all the files in it.
        let paint = Painting::new(&script.source, &script.functions);
        for (f, idx) in targets {
            let Some((_, text)) = texts.by_id.get(&f.id) else {
                continue;
            };
            match cached_remap(remaps, map, script, f, &idx, text) {
                Ok(r) => {
                    let c = correlate_mapped(f, &paint, &r);
                    match bundled.get_mut(&f.id) {
                        Some(into) => rd_correlate::merge(into, c),
                        None => {
                            bundled.insert(f.id.clone(), c);
                        }
                    }
                }
                Err(RemapError::OtherSource) => {
                    notes.warnings.insert(
                        ("source_mismatch".into(), f.path.clone()),
                        format!(
                            "{}: the server ran a build of another version of this file ({}); rebuild, or restart the dev server",
                            f.path, map.origin
                        ),
                    );
                }
                Err(_) => {}
            }
        }
    }
    for (fid, mut c) in bundled {
        if c.is_empty() {
            continue;
        }
        if let Some(f) = files.iter().find(|f| f.id == fid) {
            // Blocks in the file's order, whichever script reported them.
            let order: HashMap<&str, usize> = f
                .blocks
                .iter()
                .enumerate()
                .map(|(i, b)| (b.id.as_str(), i))
                .collect();
            c.blocks
                .sort_by_key(|b| order.get(b.as_str()).copied().unwrap_or(usize::MAX));
        }
        match cov.get_mut(&fid) {
            Some(into) => rd_correlate::merge(into, c),
            None => {
                cov.insert(fid, c);
            }
        }
    }
}

fn correlate(
    scan: &ProjectScan,
    texts: &Texts,
    window: &WindowData,
    backend: &[(String, RawBackendCoverage)],
    remaps: &RemapCache,
    notes: &mut Notes<'_>,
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
                correlate_v8_backend(name, files, texts, scripts, remaps, &mut cov, notes);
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

/// `backend_not_measured`: Node backends with scanned files whose V8 scripts
/// matched none of them in the whole run (none was such a file, and no
/// source map named one), so every block counts as not run.
fn not_measured(
    project: &Project,
    scan: &ProjectScan,
    stats: &BTreeMap<String, ScriptStats>,
    measured: &HashSet<String>,
) -> Option<String> {
    let mut parts = Vec::new();
    let mut unmapped = 0;
    for b in &project.cfg.backends {
        if b.runtime != rd_config::Runtime::Node || measured.contains(&b.name) {
            continue;
        }
        let files = scan
            .backends
            .iter()
            .find(|(n, _)| *n == b.name)
            .map_or(0, |(_, fs)| fs.len());
        let Some(st) = stats.get(&b.name).filter(|s| s.seen > 0) else {
            continue;
        };
        if files == 0 {
            continue;
        }
        unmapped += st.next_server_unmapped;
        parts.push(format!(
            "backend `{}`: none of the {} scripts V8 ran is one of its {} or has a source map that names one",
            b.name,
            st.seen,
            super::count(files, "scanned file")
        ));
    }
    if parts.is_empty() {
        return None;
    }
    let mut msg = format!(
        "{}, so its blocks count as not run. Check that `root` holds the code the server runs, and that RelicDig measures the process that serves requests: when a launcher forks the server, set `backend[].process` to a glob on the server's main script",
        parts.join("; ")
    );
    if unmapped > 0 {
        msg.push_str(&format!(
            ". {} under .next/server have no source map: for `next build --webpack`, set `experimental.serverSourceMaps: true` in next.config and build again",
            super::count(unmapped as usize, "script")
        ));
    }
    Some(msg)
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

/// Shows the run's warnings under the summary: each run-level warning in
/// full, and the warnings about files as one line per code. `results.json`
/// and `summary.md` have every warning in full.
fn print_warnings(out: &Out, warnings: &[Warning]) {
    for line in warning_lines(warnings) {
        out.warn(&line);
    }
}

fn warning_lines(warnings: &[Warning]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut files: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for w in warnings {
        match &w.file {
            Some(f) => files.entry(w.code.as_str()).or_default().push(f.as_str()),
            None => lines.push(format!("{} ({})", w.message, w.code)),
        }
    }
    for (code, list) in files {
        let shown = list.iter().take(3).copied().collect::<Vec<_>>().join(", ");
        let more = match list.len().saturating_sub(3) {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        lines.push(format!(
            "{code} for {}: {shown}{more} (see results.json)",
            super::count(list.len(), "file")
        ));
    }
    lines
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
    /// `--repeat`: runs per test.
    repeats: u32,
    workers: u32,
    remaps: RemapCache,
    /// Backends whose V8 scripts matched a scanned file in some test.
    measured: Mutex<HashSet<String>>,
}

/// What happened to one test, plus whether the backend crashed during it.
struct TestRun {
    result: TestResult,
    crashed: Vec<String>,
    collector_failed: bool,
}

/// Open a test window and reset the backends. Returns the trace ID and, if
/// the reset failed, why.
async fn begin_test(stack: &mut Stack, test: &TestCase) -> (String, Option<String>) {
    let trace_id = stack.gateway.open_window(&test.id);
    let infra = match stack.reset().await {
        Ok(()) => None,
        Err((name, e)) => Some(format!(
            "could not reset backend `{name}` before the test: {e}"
        )),
    };
    (trace_id, infra)
}

/// After the test: wait for the settle window, read the backends, close the
/// window and correlate.
#[allow(clippy::too_many_arguments)]
async fn end_test(
    cx: &Ctx<'_>,
    stack: &mut Stack,
    test: &TestCase,
    repeat: Option<u32>,
    trace_id: String,
    outcome: Outcome,
    mut infra: Option<String>,
    warnings: &Mutex<BTreeMap<(String, String), String>>,
) -> TestRun {
    let cfg = &cx.project.cfg;
    let logs = cx.store.logs();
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

    let stem = match repeat {
        Some(r) => format!("{}-r{r}", test.id),
        None => test.id.clone(),
    };
    if cx.args.keep_raw {
        let raw_dir = cx.store.dir.join("raw");
        let _ = std::fs::create_dir_all(&raw_dir);
        let raw =
            json!({ "test": test, "repeat": repeat, "hits": window.hits, "backend": snapshot });
        let _ = std::fs::write(
            raw_dir.join(format!("{stem}.json")),
            serde_json::to_vec_pretty(&raw).unwrap_or_default(),
        );
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs.join(format!("gateway-w{}.log", stack.worker)))
    {
        for r in &window.requests {
            let _ = writeln!(
                f,
                "{stem} {} {} {} {}ms backend={} traceparent={}",
                r.method, r.path, r.status, r.ms, r.backend, r.traceparent
            );
        }
        let _ = writeln!(f, "{stem} browser blocks hit: {}", window.hits.len());
    }

    let coverage = match (warnings.lock(), cx.measured.lock()) {
        (Ok(mut w), Ok(mut m)) => {
            let mut notes = Notes {
                warnings: &mut w,
                measured: &mut m,
            };
            correlate(
                cx.scan, cx.texts, &window, &snapshot, &cx.remaps, &mut notes,
            )
        }
        _ => BTreeMap::new(),
    };
    TestRun {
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
            repeat,
            repeats: None,
            repeat_statuses: Vec::new(),
            nondeterministic: Vec::new(),
            requests: window.requests,
            coverage,
        },
        crashed,
        collector_failed,
    }
}

/// Spawn mode: run one test in its own runner process.
async fn run_one(
    cx: &Ctx<'_>,
    stack: &mut Stack,
    test: &TestCase,
    repeat: Option<u32>,
    warnings: &Mutex<BTreeMap<(String, String), String>>,
) -> Result<TestRun> {
    let cfg = &cx.project.cfg;
    let (trace_id, infra) = begin_test(stack, test).await;
    let outcome = if infra.is_none() {
        cx.runner
            .run_one(
                test,
                &stack.gateway.url(),
                Duration::from_secs(cfg.run.test_timeout_s),
                &cx.store.logs().join(format!("runner-{}.log", test.id)),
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
    Ok(end_test(cx, stack, test, repeat, trace_id, outcome, infra, warnings).await)
}

/// A test that never ran.
fn not_run(test: &TestCase, worker: u32, repeat: Option<u32>, reason: &str) -> TestResult {
    TestResult {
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
        worker,
        repeat,
        repeats: None,
        repeat_statuses: Vec::new(),
        nondeterministic: Vec::new(),
        requests: Vec::new(),
        coverage: BTreeMap::new(),
    }
}

/// Blocks, hit lines and missed lines of one file across repeats.
type FileUnion = (
    Vec<String>,
    std::collections::BTreeSet<u32>,
    std::collections::BTreeSet<u32>,
);

/// One `--repeat` result from all runs of a test: the union of their
/// coverage, the first failure's status and error, and the blocks that were
/// hit in some runs but not in others.
fn merge_repeats(mut runs: Vec<TestResult>) -> TestResult {
    runs.sort_by_key(|r| r.repeat);
    let mut out = runs[0].clone();
    if let Some(bad) = runs.iter().find(|r| r.status.is_failure()) {
        out.status = bad.status;
        out.error = bad.error.clone();
    }
    out.repeat = None;
    out.repeats = Some(runs.len() as u32);
    out.repeat_statuses = runs.iter().map(|r| r.status).collect();
    out.settled_ms = runs.iter().map(|r| r.settled_ms).max().unwrap_or(0);
    out.settle_capped = runs.iter().any(|r| r.settle_capped);
    let mut files: BTreeMap<String, FileUnion> = BTreeMap::new();
    for r in &runs {
        for (fid, c) in &r.coverage {
            let e = files.entry(fid.clone()).or_default();
            for b in &c.blocks {
                if !e.0.contains(b) {
                    e.0.push(b.clone());
                }
            }
            e.1.extend(c.lines_hit.iter().copied());
            e.2.extend(c.lines_miss.iter().copied());
        }
    }
    out.coverage = files
        .into_iter()
        .map(|(fid, (blocks, hit, miss))| {
            let lines_miss = miss.difference(&hit).copied().collect();
            (
                fid,
                FileCoverage {
                    blocks,
                    lines_hit: hit.into_iter().collect(),
                    lines_miss,
                },
            )
        })
        .collect();
    // Runs that never reached the app (infra errors) say nothing about determinism.
    let measured: Vec<&TestResult> = runs
        .iter()
        .filter(|r| r.status != TestStatus::InfraError)
        .collect();
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for r in &measured {
        for c in r.coverage.values() {
            for b in &c.blocks {
                *seen.entry(b.as_str()).or_default() += 1;
            }
        }
    }
    out.nondeterministic = seen
        .into_iter()
        .filter(|(_, n)| *n < measured.len())
        .map(|(b, _)| b.to_string())
        .collect();
    out
}

/// One test (or one repeat of it) to run.
#[derive(Clone)]
struct Job {
    /// Position in the listing.
    idx: usize,
    test: TestCase,
    /// Repeat index with `--repeat`, else `None`.
    repeat: Option<u32>,
}

/// What the workers share while they run.
struct Shared {
    queue: Mutex<std::collections::VecDeque<Job>>,
    warnings: Mutex<BTreeMap<(String, String), String>>,
    header: Mutex<Header>,
    /// Finished repeats of tests that still have repeats to go.
    partial: Mutex<HashMap<usize, Vec<TestResult>>>,
    collector_failed: std::sync::atomic::AtomicBool,
    crashes: std::sync::atomic::AtomicU32,
    workers_stopped: std::sync::atomic::AtomicU32,
    /// Why the last worker stopped, for tests no worker was left to run.
    stop_reason: Mutex<Option<String>>,
    /// Per-test overhead samples, in milliseconds.
    overheads: Mutex<Vec<u64>>,
    between_tests_hits: std::sync::atomic::AtomicU64,
    late_requests: std::sync::atomic::AtomicU64,
    /// What proxy mode served and instrumented, over every worker.
    frontend_stats: Mutex<rd_gateway::FrontendStats>,
    /// Lines to print once the stacks are down (`docker.keep`).
    notices: Mutex<Vec<String>>,
    /// Script counts per Node backend, over all workers.
    script_stats: Mutex<BTreeMap<String, ScriptStats>>,
}

impl Shared {
    fn next(&self) -> Option<Job> {
        self.queue.lock().ok()?.pop_front()
    }
}

/// Store a finished test (once all its repeats are in) and print it.
fn finish(cx: &Ctx<'_>, sh: &Shared, job: &Job, result: TestResult, cycle: Duration) -> Result<()> {
    if result.status != TestStatus::InfraError {
        let own = (cycle.as_millis() as u64).saturating_sub(result.duration_ms + result.settled_ms);
        if let Ok(mut o) = sh.overheads.lock() {
            o.push(own);
        }
    }
    let done = if cx.repeats <= 1 {
        Some(result)
    } else {
        let mut partial = sh
            .partial
            .lock()
            .map_err(|_| anyhow::anyhow!("repeat state poisoned"))?;
        let runs = partial.entry(job.idx).or_default();
        runs.push(result);
        if runs.len() as u32 >= cx.repeats {
            partial.remove(&job.idx).map(merge_repeats)
        } else {
            None
        }
    };
    if let Some(t) = done {
        let stem = cx.store.write_test(&t)?;
        if let Ok(mut h) = sh.header.lock() {
            h.order.push(stem);
            cx.store.write_header(&h)?;
        }
        print_result(cx, &t);
    }
    Ok(())
}

/// Restart whatever crashed during a test. `Some(reason)` when the worker
/// must stop (a second crash, or a restart that failed).
async fn handle_crashes(
    cx: &Ctx<'_>,
    sh: &Shared,
    stack: &mut Stack,
    crashed: &[String],
) -> Option<String> {
    use std::sync::atomic::Ordering;
    sh.crashes.fetch_add(crashed.len() as u32, Ordering::SeqCst);
    for name in crashed {
        let what = if name == DEV_SERVER {
            "the frontend dev server".to_string()
        } else {
            format!("backend `{name}`")
        };
        let prefix = if cx.workers > 1 {
            format!("worker {}: ", stack.worker)
        } else {
            String::new()
        };
        if stack.note_crash(name) >= 2 {
            return Some(format!("{prefix}{what} crashed twice; this worker stopped"));
        }
        cx.out
            .warn(&format!("{prefix}{what} crashed; restarting it once"));
        if let Err(e) = stack.restart(name).await {
            return Some(format!("{prefix}{what} could not be restarted: {e:#}"));
        }
    }
    None
}

fn stop_worker(sh: &Shared, reason: String) {
    use std::sync::atomic::Ordering;
    sh.workers_stopped.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut r) = sh.stop_reason.lock() {
        *r = Some(reason);
    }
}

/// Run-level warnings about what proxy mode served: nothing instrumented,
/// no script through the gateway, no hit at all, dev server errors.
fn frontend_warnings(
    s: &rd_gateway::FrontendStats,
    frontend_files: usize,
    sourcemaps: bool,
) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if frontend_files > 0 && s.scripts > 0 && s.instrumented == 0 {
        // `next start` built without browser maps: no script has a map
        // comment. (`next dev` also serves a few small chunks with none,
        // next to the ones with maps.)
        let next_without_maps = s.next_no_map > 0 && s.no_map + s.library == s.scripts;
        let fix = if !sourcemaps {
            "turn `frontend.sourcemaps` on"
        } else if next_without_maps {
            "Next.js serves its production chunks without source maps: set `productionBrowserSourceMaps: true` in next.config and run `next build` again"
        } else if s.not_ours > 0 {
            "check that `frontend.root` holds the files the dev server's source maps name"
        } else if s.map_unreadable > 0 {
            "check that the dev server serves the source maps its scripts name"
        } else {
            "have the dev server write source maps (for webpack, a `devtool` such as `source-map`)"
        };
        out.push((
            "frontend_not_instrumented",
            format!(
                "the gateway served {} scripts and put counters in none, so no frontend block could be hit ({}); {fix}",
                s.scripts,
                s.reasons()
            ),
        ));
    }
    if s.pages > 0 && s.scripts == 0 {
        out.push((
            "frontend_no_scripts",
            format!(
                "the gateway served {} HTML pages but no script, so no frontend block could be hit; scripts from another host (a CDN `assetPrefix`, absolute script URLs) bypass the gateway",
                s.pages
            ),
        ));
    }
    if s.instrumented > 0 && s.hits == 0 {
        out.push((
            "frontend_no_hits",
            format!(
                "{} scripts got counters, but no test hit a frontend block: the page may never have run them (it did not hydrate, or something blocked the prelude's requests to /__relicdig/)",
                s.instrumented
            ),
        ));
    }
    if s.dev_server_errors > 0 {
        out.push((
            "dev_server_errors",
            format!(
                "{} requests to the frontend dev server failed (a GET, HEAD or OPTIONS after one retry) and were answered 502, so tests that needed them may have failed for this reason; first: {}",
                s.dev_server_errors,
                s.error_samples.join("; ")
            ),
        ));
    }
    out
}

/// Hand the gateway's counters to the run and stop the stack.
async fn retire(sh: &Shared, stack: Stack) {
    use std::sync::atomic::Ordering;
    sh.between_tests_hits
        .fetch_add(stack.gateway.between_tests_hits(), Ordering::SeqCst);
    sh.late_requests
        .fetch_add(stack.gateway.late_requests(), Ordering::SeqCst);
    if let Ok(mut s) = sh.frontend_stats.lock() {
        s.add(&stack.gateway.frontend_stats());
    }
    if let Ok(mut w) = sh.warnings.lock() {
        for g in stack.gateway.warnings() {
            w.insert((g.code, g.file), g.message);
        }
    }
    if let Some(n) = stack.docker.as_ref().and_then(|d| d.keep_notice()) {
        if let Ok(mut notices) = sh.notices.lock() {
            notices.push(n);
        }
    }
    if let Ok(mut all) = sh.script_stats.lock() {
        for (name, s) in stack.script_stats() {
            *all.entry(name).or_default() += s;
        }
    }
    stack.stop().await;
}

/// Spawn mode: take tests from the shared queue, one runner process each.
async fn spawn_worker(cx: &Ctx<'_>, sh: &Shared, mut stack: Stack) -> Result<()> {
    use std::sync::atomic::Ordering;
    while let Some(job) = sh.next() {
        cx.out.event(
            "test_started",
            json!({ "id": job.test.id, "title": job.test.title, "file": job.test.file, "line": job.test.line, "worker": stack.worker, "repeat": job.repeat }),
        );
        let started = Instant::now();
        let run = match run_one(cx, &mut stack, &job.test, job.repeat, &sh.warnings).await {
            Ok(r) => r,
            Err(e) => {
                retire(sh, stack).await;
                return Err(e);
            }
        };
        if run.collector_failed {
            sh.collector_failed.store(true, Ordering::SeqCst);
        }
        finish(cx, sh, &job, run.result, started.elapsed())?;
        if let Some(reason) = handle_crashes(cx, sh, &mut stack, &run.crashed).await {
            stop_worker(sh, reason);
            break;
        }
    }
    retire(sh, stack).await;
    Ok(())
}

/// Fixture mode: one runner process for this stack's tests; the
/// `@relicdig/playwright` fixture reports each test's start and end through
/// the gateway, and the stack is reset and read around each.
async fn fixture_worker(
    cx: &Ctx<'_>,
    sh: &Shared,
    mut stack: Stack,
    mut rx: tokio::sync::mpsc::Receiver<rd_gateway::FixtureRequest>,
    jobs: Vec<Job>,
) -> Result<()> {
    use rd_gateway::FixtureCall;
    use std::sync::atomic::Ordering;
    let w = stack.worker;
    let fixture_url = format!("{}/__relicdig/{}", stack.gateway.url(), stack.nonce);
    let env = vec![("RELICDIG_FIXTURE_URL".to_string(), fixture_url)];
    let tests: Vec<TestCase> = jobs.iter().map(|j| j.test.clone()).collect();
    let batches = split_batches(cx, &tests);
    // How many runs of each test (by listing index) have been recorded.
    let mut done: HashMap<usize, u32> = HashMap::new();
    let mut stopped: Option<String> = None;
    let log = cx.store.logs().join(format!("runner-w{w}.log"));
    let timeout = Duration::from_secs(
        cx.project.cfg.run.test_timeout_s * (tests.len() as u64 * u64::from(cx.repeats)).max(1),
    );

    let gateway_url = stack.gateway.url();
    'batches: for batch in batches {
        if stopped.is_some() {
            break;
        }
        let run = cx
            .runner
            .run_batch(&batch, &gateway_url, &env, cx.repeats, timeout, &log);
        tokio::pin!(run);
        // The test that has begun and not ended yet.
        let mut current: Option<(Job, String, Option<String>, Instant, Instant)> = None;
        loop {
            tokio::select! {
                req = rx.recv() => {
                    let Some(req) = req else { break 'batches };
                    match req.call {
                        FixtureCall::Begin(b) => {
                            if let Some(reason) = &stopped {
                                let _ = req.reply.send(Err(format!("RelicDig stopped this worker: {reason}")));
                                continue;
                            }
                            let cycle = Instant::now();
                            let job = jobs
                                .iter()
                                .find(|j| j.test.project == b.project && j.test.file == b.file && j.test.title == b.title)
                                .cloned()
                                .unwrap_or_else(|| Job {
                                    idx: usize::MAX,
                                    test: TestCase {
                                        id: rd_model::test_id(&b.project, &b.file, &b.title),
                                        project: b.project.clone(),
                                        file: b.file.clone(),
                                        line: b.line,
                                        column: 0,
                                        title: b.title.clone(),
                                    },
                                    repeat: None,
                                });
                            let job = Job {
                                repeat: (cx.repeats > 1).then_some(b.repeat),
                                ..job
                            };
                            cx.out.event(
                                "test_started",
                                json!({ "id": job.test.id, "title": job.test.title, "file": job.test.file, "line": job.test.line, "worker": w, "repeat": job.repeat }),
                            );
                            let (trace, infra) = begin_test(&mut stack, &job.test).await;
                            current = Some((job, trace, infra, cycle, Instant::now()));
                            let _ = req.reply.send(Ok(()));
                        }
                        FixtureCall::End(e) => {
                            let Some((job, trace, infra, cycle, ran)) = current.take() else {
                                let _ = req.reply.send(Err("test-end without test-begin".into()));
                                continue;
                            };
                            let status = match e.status.as_str() {
                                "passed" => TestStatus::Passed,
                                "skipped" => TestStatus::Skipped,
                                "timedOut" => TestStatus::TimedOut,
                                _ => TestStatus::Failed,
                            };
                            let outcome = Outcome {
                                status: if infra.is_some() { TestStatus::InfraError } else { status },
                                duration_ms: ran.elapsed().as_millis() as u64,
                                error: e.error.map(|m| rd_runner::strip_ansi(&m)),
                            };
                            let run = end_test(cx, &mut stack, &job.test, job.repeat, trace, outcome, infra, &sh.warnings).await;
                            if run.collector_failed {
                                sh.collector_failed.store(true, Ordering::SeqCst);
                            }
                            if let Some(reason) = handle_crashes(cx, sh, &mut stack, &run.crashed).await {
                                stopped = Some(reason);
                            }
                            *done.entry(job.idx).or_default() += 1;
                            if job.idx != usize::MAX {
                                finish(cx, sh, &job, run.result, cycle.elapsed())?;
                            }
                            let _ = req.reply.send(Ok(()));
                        }
                    }
                }
                code = &mut run => {
                    let code = code.map_err(|e| fail(Code::Environment, e.to_string()))?;
                    if let Some((job, ..)) = current.take() {
                        let _ = stack.gateway.close_window();
                        let why = match code {
                            None => "the test process ran past its time limit and was stopped".to_string(),
                            Some(c) => format!("the test process exited (code {c}) during this test"),
                        };
                        *done.entry(job.idx).or_default() += 1;
                        finish(cx, sh, &job, not_run(&job.test, w, job.repeat, &why), Duration::ZERO)?;
                    }
                    break;
                }
            }
        }
    }
    if let Some(reason) = &stopped {
        stop_worker(sh, reason.clone());
    }
    // Tests the fixture never reported.
    for job in &jobs {
        let have = done.get(&job.idx).copied().unwrap_or(0);
        for r in have..cx.repeats {
            let reason = stopped.clone().unwrap_or_else(|| {
                "the fixture never reported this test; in fixture mode the test file must import `test` from `@relicdig/playwright` (see docs/configuration.md)".into()
            });
            let repeat = (cx.repeats > 1).then_some(r);
            finish(
                cx,
                sh,
                job,
                not_run(&job.test, w, repeat, &reason),
                Duration::ZERO,
            )?;
        }
    }
    retire(sh, stack).await;
    Ok(())
}

/// Split a stack's tests into runner invocations short enough for the shell.
fn split_batches(cx: &Ctx<'_>, tests: &[TestCase]) -> Vec<Vec<TestCase>> {
    let mut out: Vec<Vec<TestCase>> = Vec::new();
    let mut cur: Vec<TestCase> = Vec::new();
    let limit =
        rd_runner::playwright::MAX_LINE.saturating_sub(cx.project.cfg.e2e.command.len() + 400);
    let mut len = 0;
    for t in tests {
        let add = t.file.len() + 12;
        if !cur.is_empty() && len + add > limit {
            out.push(std::mem::take(&mut cur));
            len = 0;
        }
        len += add;
        cur.push(t.clone());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Order tests longest first by their last known duration; tests with no
/// history go first, alphabetically, since their cost is unknown.
fn schedule(tests: &[TestCase], history: &BTreeMap<String, u64>) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..tests.len()).collect();
    idx.sort_by(|a, b| {
        let (ta, tb) = (&tests[*a], &tests[*b]);
        match (history.get(&ta.id), history.get(&tb.id)) {
            (None, None) => ta.title.cmp(&tb.title),
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            (Some(x), Some(y)) => y.cmp(x).then(ta.title.cmp(&tb.title)),
        }
    });
    idx
}

/// Fixture mode: deal tests to stacks longest first, each to the stack with
/// the least work so far.
fn deal(
    order: &[usize],
    tests: &[TestCase],
    history: &BTreeMap<String, u64>,
    workers: u32,
) -> Vec<Vec<usize>> {
    let mut bins: Vec<(u64, Vec<usize>)> = vec![(0, Vec::new()); workers as usize];
    for &i in order {
        let cost = history.get(&tests[i].id).copied().unwrap_or(1000);
        if let Some(b) = bins.iter_mut().min_by_key(|b| b.0) {
            b.0 += cost;
            b.1.push(i);
        }
    }
    bins.into_iter().map(|b| b.1).collect()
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
    let worker = if cx.workers > 1 {
        format!("[w{}] ", t.worker)
    } else {
        String::new()
    };
    cx.out.line(&format!(
        "  {} {worker}{:<w$}  {:>6} ms  fe {:>2}/{}  be {:>2}/{}  {} req",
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
    if !t.nondeterministic.is_empty() {
        cx.out.line(&format!(
            "      {} differed between the {} runs",
            super::count(t.nondeterministic.len(), "block"),
            t.repeats.unwrap_or(0)
        ));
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

/// `relicdig doctor --start`: build the .NET backends as a run does, with
/// the build logs in `dir/logs`.
pub(crate) async fn build_dotnet_for_check(
    project: &Project,
    scan: &ProjectScan,
    dir: &std::path::Path,
    agents: &std::path::Path,
    out: &Out,
) -> Result<Vec<DotnetApp>> {
    if !project
        .cfg
        .backends
        .iter()
        .any(|b| b.runtime == rd_config::Runtime::Dotnet && b.entry.is_some())
    {
        return Ok(Vec::new());
    }
    let texts = Texts::load(project, scan)?;
    let store = RunStore {
        dir: dir.to_path_buf(),
    };
    std::fs::create_dir_all(store.logs())?;
    build_dotnet(project, scan, &texts, &store, agents, out).await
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
pub async fn serve(global: &Global, serve: &crate::cli::ServeArgs, out: &Out) -> Result<Code> {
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
        yes: serve.yes,
        suggest: false,
        gateway_host: None,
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
    let mut project = Project::load(global, out, &args.refs).await?;
    apply_overrides(&mut project, args, manual)?;
    if let Some(host) = args.gateway_host {
        if !host.is_loopback() {
            out.warn(&format!(
                "the gateway listens on {host}: anyone who can reach this machine's gateway ports can use your app and its backends through it while the run lasts"
            ));
        }
        project.gateway_host = host;
    }
    stack::check_supported(&project)?;
    crate::approve::check(&project, args.yes, !manual, out)?;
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
    for n in &scan.notes {
        out.line(&format!("      {n}"));
    }
    out.event("scan_done", json!({ "frontend": { "files": scan.frontend.len(), "blocks": fe_total }, "backend": { "files": scan.backend_files(), "blocks": be_total } }));
    let texts = Texts::load(&project, &scan)?;
    let scanned_sets = scan.scanned_sets(&project)?;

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
    let originals = Arc::new(rd_gateway::Originals::new(
        scan.frontend
            .iter()
            .filter_map(|f| {
                let (abs, text) = texts.by_id.get(&f.id)?;
                Some((abs.clone(), f.clone(), text.clone()))
            })
            .collect(),
    ));
    let workers = project.cfg.run.workers;
    let fixture_mode = project.cfg.run.mode == rd_config::RunMode::Fixture;
    let logs_dir = store.logs();
    let mut receivers = Vec::new();
    let mut starts = Vec::new();
    for w in 0..workers {
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let tx = if fixture_mode {
            let (tx, rx) = tokio::sync::mpsc::channel(8);
            receivers.push(Some(rx));
            Some(tx)
        } else {
            receivers.push(None);
            None
        };
        let (project, logs_dir, agents, dotnet, originals, docker, sets) = (
            &project,
            &logs_dir,
            &agents,
            &dotnet,
            &originals,
            docker.as_ref(),
            &scanned_sets,
        );
        starts.push(async move {
            Stack::start(
                project, w, logs_dir, agents, &nonce, dotnet, originals, tx, docker, sets,
            )
            .await
        });
    }
    let stacks = futures_util::future::try_join_all(starts).await?;
    for stack in &stacks {
        let prefix = if workers > 1 {
            format!("worker {}: ", stack.worker)
        } else {
            String::new()
        };
        if let Some(d) = &stack.docker {
            out.line(&format!(
                "      {prefix}docker compose project {} (override {})",
                d.project,
                d.override_file.display()
            ));
        }
        if let Some(d) = &stack.dev_server {
            out.line(&format!(
                "      {prefix}frontend dev server (log {})",
                d.log_path.display()
            ));
        }
        for b in &stack.backends {
            out.line(&format!(
                "      {prefix}backend {} ({}) on 127.0.0.1:{}",
                b.name,
                b.runtime.as_str(),
                b.ctx.app_port
            ));
        }
        out.line(&format!("      {prefix}gateway {}", stack.gateway.url()));
        out.event(
            "stack_ready",
            json!({ "worker": stack.worker, "gateway": stack.gateway.url(), "backends": stack.backends.iter().map(|b| json!({ "name": b.name, "port": b.ctx.app_port })).collect::<Vec<_>>() }),
        );
    }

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
            workers: Default::default(),
        }),
    };
    runner.set_workers(workers);

    out.stage(
        4,
        stages,
        if manual { "Recording" } else { "Running tests" },
    );
    let listed = match runner.list(&store.logs().join("runner-list.log")).await {
        Ok(t) => t,
        Err(e) => {
            for s in stacks {
                s.stop().await;
            }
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
    let repeats = args.repeat.unwrap_or(1).max(1);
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
        repeats,
        workers,
        remaps: Mutex::new(HashMap::new()),
        measured: Mutex::new(HashSet::new()),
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
    // Longest first across several stacks; the listing's order for one.
    let history = store::read_history(&project.out_dir);
    let order: Vec<usize> = if workers > 1 {
        schedule(&tests, &history)
    } else {
        (0..tests.len()).collect()
    };
    let mut queue = std::collections::VecDeque::new();
    if !fixture_mode {
        for &i in &order {
            for r in 0..repeats {
                queue.push_back(Job {
                    idx: i,
                    test: tests[i].clone(),
                    repeat: (repeats > 1).then_some(r),
                });
            }
        }
    }
    let sh = Shared {
        queue: Mutex::new(queue),
        warnings: Mutex::new(warnings),
        header: Mutex::new(header),
        partial: Mutex::new(HashMap::new()),
        collector_failed: Default::default(),
        crashes: Default::default(),
        workers_stopped: Default::default(),
        stop_reason: Mutex::new(None),
        overheads: Mutex::new(Vec::new()),
        between_tests_hits: Default::default(),
        late_requests: Default::default(),
        frontend_stats: Mutex::new(Default::default()),
        notices: Mutex::new(Vec::new()),
        script_stats: Mutex::new(BTreeMap::new()),
    };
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
            stacks[0].gateway.url()
        ));
        out.line("      press Enter (or Ctrl+C) to stop and write the report");
    }

    let work = async {
        if fixture_mode {
            let bins = deal(&order, &tests, &history, workers);
            let futs = stacks
                .into_iter()
                .zip(receivers)
                .zip(bins)
                .map(|((stack, rx), bin)| {
                    let jobs: Vec<Job> = bin
                        .iter()
                        .map(|&i| Job {
                            idx: i,
                            test: tests[i].clone(),
                            repeat: None,
                        })
                        .collect();
                    let (cx, sh) = (&cx, &sh);
                    async move {
                        match rx {
                            Some(rx) => fixture_worker(cx, sh, stack, rx, jobs).await,
                            None => spawn_worker(cx, sh, stack).await,
                        }
                    }
                });
            futures_util::future::try_join_all(futs).await.map(|_| ())
        } else {
            let futs = stacks.into_iter().map(|s| spawn_worker(&cx, &sh, s));
            futures_util::future::try_join_all(futs).await.map(|_| ())
        }
    };
    let mut interrupted = false;
    tokio::select! {
        biased;
        _ = &mut ctrl_c => { interrupted = true; }
        r = work => { r?; }
    }
    // Tests no worker was left to run (every worker stopped).
    while let Some(job) = sh.next() {
        let reason = sh
            .stop_reason
            .lock()
            .ok()
            .and_then(|r| r.clone())
            .unwrap_or_else(|| "the run was interrupted".into());
        finish(
            &cx,
            &sh,
            &job,
            not_run(&job.test, 0, job.repeat, &reason),
            Duration::ZERO,
        )?;
    }
    // Repeats cut short by an interrupt still report what ran.
    let leftover: Vec<Vec<TestResult>> = sh
        .partial
        .lock()
        .map(|mut p| p.drain().map(|(_, v)| v).collect())
        .unwrap_or_default();
    for runs in leftover {
        let t = merge_repeats(runs);
        let stem = store.write_test(&t)?;
        if let Ok(mut h) = sh.header.lock() {
            h.order.push(stem);
        }
    }
    for n in sh.notices.lock().map(|n| n.clone()).unwrap_or_default() {
        out.line(&format!("      {n}"));
    }

    out.stage(5, stages, "Writing results");
    use std::sync::atomic::Ordering;
    let between = sh.between_tests_hits.load(Ordering::SeqCst);
    let late = sh.late_requests.load(Ordering::SeqCst);
    let collector_failed = sh.collector_failed.load(Ordering::SeqCst);
    let crashes = sh.crashes.load(Ordering::SeqCst);
    let workers_stopped = sh.workers_stopped.load(Ordering::SeqCst);
    let overheads = sh.overheads.into_inner().unwrap_or_default();
    let frontend_stats = sh.frontend_stats.into_inner().unwrap_or_default();
    let mut warnings = sh.warnings.into_inner().unwrap_or_default();
    let mut header = sh
        .header
        .into_inner()
        .map_err(|_| anyhow::anyhow!("run state poisoned"))?;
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
    if let Some(f) = project
        .cfg
        .frontend
        .as_ref()
        .filter(|f| f.mode == rd_config::FrontendMode::Proxy)
    {
        for (code, message) in frontend_warnings(&frontend_stats, scan.frontend.len(), f.sourcemaps)
        {
            warnings.insert((code.into(), String::new()), message);
        }
    }
    let measured = cx.measured.lock().map(|m| m.clone()).unwrap_or_default();
    let script_stats = sh.script_stats.into_inner().unwrap_or_default();
    if let Some(w) = not_measured(&project, &scan, &script_stats, &measured) {
        warnings.insert(("backend_not_measured".into(), String::new()), w);
    }
    // Results in the listing's order, whichever worker ran them.
    let position: HashMap<&str, usize> = tests
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id.as_str(), i))
        .collect();
    header
        .order
        .sort_by_key(|stem| position.get(stem.as_str()).copied().unwrap_or(usize::MAX));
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
        hits_between_tests: between,
        late_requests: late,
        backend_crashes: crashes,
        startup_ms,
        overhead_ms: (!overheads.is_empty())
            .then(|| overheads.iter().sum::<u64>() / overheads.len() as u64),
        workers_stopped,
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
    print_warnings(out, &results.warnings);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warnings_are_shown_whole_for_the_run_and_one_line_per_code_for_files() {
        let w = |code: &str, file: Option<&str>, message: &str| Warning {
            code: code.into(),
            file: file.map(str::to_string),
            message: message.into(),
        };
        let lines = warning_lines(&[
            w("no_sourcemap", Some("src/a.tsx"), "matched by name"),
            w("frontend_not_instrumented", None, "no script got counters"),
            w("no_sourcemap", Some("src/b.tsx"), "matched by name"),
            w("no_sourcemap", Some("src/c.tsx"), "matched by name"),
            w("no_sourcemap", Some("src/d.tsx"), "matched by name"),
            w("source_edited", Some("src/e.tsx"), "edited"),
        ]);
        assert_eq!(
            lines,
            [
                "no script got counters (frontend_not_instrumented)",
                "no_sourcemap for 4 files: src/a.tsx, src/b.tsx, src/c.tsx and 1 more (see results.json)",
                "source_edited for 1 file: src/e.tsx (see results.json)",
            ]
        );
        assert!(warning_lines(&[]).is_empty());
    }

    fn case(title: &str) -> TestCase {
        TestCase {
            id: format!("t_{title}"),
            project: "p".into(),
            file: "a.spec.js".into(),
            line: 1,
            column: 1,
            title: title.into(),
        }
    }

    fn result(
        status: TestStatus,
        repeat: u32,
        blocks: &[&str],
        hit: &[u32],
        miss: &[u32],
    ) -> TestResult {
        let mut coverage = BTreeMap::new();
        coverage.insert(
            "f_1".to_string(),
            FileCoverage {
                blocks: blocks.iter().map(|b| b.to_string()).collect(),
                lines_hit: hit.to_vec(),
                lines_miss: miss.to_vec(),
            },
        );
        let mut r = not_run(&case("x"), 0, Some(repeat), "");
        r.status = status;
        r.error = (status != TestStatus::Passed).then(|| format!("run {repeat}"));
        r.coverage = coverage;
        r
    }

    #[test]
    fn repeats_merge_into_a_union_and_flag_the_differences() {
        let merged = merge_repeats(vec![
            result(TestStatus::Failed, 1, &["b_a", "b_c"], &[1, 3], &[2]),
            result(TestStatus::Passed, 0, &["b_a", "b_b"], &[1, 2], &[3]),
            result(TestStatus::InfraError, 2, &[], &[], &[]),
        ]);
        assert_eq!(merged.repeats, Some(3));
        assert_eq!(
            merged.repeat_statuses,
            vec![
                TestStatus::Passed,
                TestStatus::Failed,
                TestStatus::InfraError
            ]
        );
        assert_eq!(merged.status, TestStatus::Failed, "the first failure wins");
        assert_eq!(merged.error.as_deref(), Some("run 1"));
        assert_eq!(merged.repeat, None);
        let c = &merged.coverage["f_1"];
        assert_eq!(c.blocks, vec!["b_a", "b_b", "b_c"]);
        assert_eq!(c.lines_hit, vec![1, 2, 3]);
        assert!(c.lines_miss.is_empty(), "a line hit in any run is hit");
        // The infra error says nothing about determinism.
        assert_eq!(merged.nondeterministic, vec!["b_b", "b_c"]);
    }

    #[test]
    fn longest_first_with_unknown_tests_up_front() {
        let tests = vec![case("b"), case("a"), case("slow"), case("fast")];
        let history: BTreeMap<String, u64> =
            [("t_slow".to_string(), 900), ("t_fast".to_string(), 100)].into();
        let order: Vec<&str> = schedule(&tests, &history)
            .into_iter()
            .map(|i| tests[i].title.as_str())
            .collect();
        assert_eq!(order, vec!["a", "b", "slow", "fast"]);
    }

    #[test]
    fn dealing_balances_the_stacks() {
        let tests: Vec<TestCase> = ["a", "b", "c", "d"].iter().map(|t| case(t)).collect();
        let history: BTreeMap<String, u64> = [
            ("t_a".to_string(), 500),
            ("t_b".to_string(), 400),
            ("t_c".to_string(), 300),
            ("t_d".to_string(), 200),
        ]
        .into();
        let order = schedule(&tests, &history);
        let bins = deal(&order, &tests, &history, 2);
        let titles: Vec<Vec<&str>> = bins
            .iter()
            .map(|b| b.iter().map(|&i| tests[i].title.as_str()).collect())
            .collect();
        assert_eq!(titles, vec![vec!["a", "d"], vec!["b", "c"]]);
    }

    #[test]
    fn frontend_warnings_name_the_cause_and_the_fix() {
        let quiet = rd_gateway::FrontendStats {
            pages: 5,
            scripts: 9,
            instrumented: 2,
            library: 7,
            hits: 40,
            ..Default::default()
        };
        assert!(frontend_warnings(&quiet, 3, true).is_empty());
        // `next start` without browser source maps.
        let next = rd_gateway::FrontendStats {
            pages: 4,
            scripts: 8,
            no_map: 6,
            next_no_map: 6,
            library: 2,
            ..Default::default()
        };
        let w = frontend_warnings(&next, 3, true);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].0, "frontend_not_instrumented");
        assert!(
            w[0].1.contains("productionBrowserSourceMaps: true"),
            "{}",
            w[0].1
        );
        assert!(
            w[0].1.contains("(6 with no source map, 2 library code)"),
            "{}",
            w[0].1
        );
        // No frontend files: nothing to instrument, nothing to say.
        assert!(frontend_warnings(&next, 0, true).is_empty());
        // `next dev` with `frontend.sourcemaps: false` (the counts of a real
        // run): the fix is the setting, not a production build.
        let dev_off = rd_gateway::FrontendStats {
            pages: 4,
            scripts: 16,
            no_map: 16,
            next_no_map: 16,
            ..Default::default()
        };
        let w = frontend_warnings(&dev_off, 3, false);
        assert!(
            w[0].1.ends_with("turn `frontend.sourcemaps` on"),
            "{}",
            w[0].1
        );
        // `next dev` with maps, but a `frontend.root` they do not name: a
        // few chunks have no map, the rest name other files.
        let dev_root = rd_gateway::FrontendStats {
            pages: 4,
            scripts: 16,
            no_map: 3,
            next_no_map: 3,
            not_ours: 13,
            ..Default::default()
        };
        let w = frontend_warnings(&dev_root, 3, true);
        assert!(
            w[0].1.ends_with(
                "check that `frontend.root` holds the files the dev server's source maps name"
            ),
            "{}",
            w[0].1
        );
        assert!(!w[0].1.contains("productionBrowserSourceMaps"));
        let codes = |s: &rd_gateway::FrontendStats| -> Vec<&str> {
            frontend_warnings(s, 3, true)
                .into_iter()
                .map(|w| w.0)
                .collect()
        };
        let cdn = rd_gateway::FrontendStats {
            pages: 2,
            ..Default::default()
        };
        assert_eq!(codes(&cdn), vec!["frontend_no_scripts"]);
        let dark = rd_gateway::FrontendStats {
            pages: 2,
            scripts: 3,
            instrumented: 1,
            dev_server_errors: 2,
            error_samples: vec!["GET /_next/static/chunks/a.js: closed".into()],
            ..Default::default()
        };
        assert_eq!(codes(&dark), vec!["frontend_no_hits", "dev_server_errors"]);
    }
}
