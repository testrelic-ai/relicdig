// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `relicdig doctor`: check what a run needs (tools, browsers, ports,
//! credentials, the config and the settings that break per-test coverage)
//! and print a fix for each problem. `--start` also starts the stack once.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use rd_config::{Config, FrontendMode, Runtime, SourceSpec};
use serde_json::json;

use crate::cli::{DoctorArgs, Global};
use crate::exit::{Code, code_of};
use crate::nextjs::{NextCommand, NextRun};
use crate::output::{Out, Style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Ok,
    Warn,
    Fail,
}

struct Check {
    level: Level,
    what: String,
    fix: Option<String>,
}

#[derive(Default)]
struct Report {
    checks: Vec<Check>,
}

impl Report {
    fn ok(&mut self, what: impl Into<String>) {
        self.checks.push(Check {
            level: Level::Ok,
            what: what.into(),
            fix: None,
        });
    }
    fn warn(&mut self, what: impl Into<String>, fix: impl Into<String>) {
        self.checks.push(Check {
            level: Level::Warn,
            what: what.into(),
            fix: Some(fix.into()),
        });
    }
    fn fail(&mut self, what: impl Into<String>, fix: impl Into<String>) {
        self.checks.push(Check {
            level: Level::Fail,
            what: what.into(),
            fix: Some(fix.into()),
        });
    }
}

/// `<program> <args>` with a time limit: stdout+stderr, or `None` when it
/// is missing or failed.
async fn output(program: &str, args: &[&str], cwd: Option<&Path>) -> Option<String> {
    let path = which::which(program).ok()?;
    let mut cmd = tokio::process::Command::new(path);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .env("NO_COLOR", "1");
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .ok()?
        .ok()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out.status.success().then_some(text)
}

/// The first `x.y[.z]` in a tool's output.
pub fn version(text: &str) -> Option<(u64, u64, u64)> {
    let re = regex::Regex::new(r"(\d+)\.(\d+)(?:\.(\d+))?").ok()?;
    let c = re.captures(text)?;
    Some((
        c[1].parse().ok()?,
        c[2].parse().ok()?,
        c.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(0),
    ))
}

fn v(t: (u64, u64, u64)) -> String {
    format!("{}.{}.{}", t.0, t.1, t.2)
}

/// Settings in a Python start command that measure the wrong process.
pub fn python_start_problem(start: &str) -> Option<String> {
    let words: Vec<&str> = start.split_whitespace().collect();
    if words
        .iter()
        .any(|w| *w == "--reload" || w.starts_with("--reload="))
    {
        return Some(
            "`--reload` runs the app in a child process RelicDig does not measure; remove it"
                .into(),
        );
    }
    for (i, w) in words.iter().enumerate() {
        let n = match *w {
            "--workers" | "-w" => words.get(i + 1).and_then(|n| n.parse::<u32>().ok()),
            w if w.starts_with("--workers=") => w["--workers=".len()..].parse().ok(),
            _ => None,
        };
        if n.is_some_and(|n| n > 1) {
            return Some(format!(
                "`{w} {}` starts several worker processes; RelicDig measures one, so use 1 (and `relicdig run --workers N` for parallel stacks)",
                n.unwrap_or_default()
            ));
        }
    }
    None
}

/// Playwright configs in the e2e root.
fn playwright_configs(root: &Path) -> Vec<PathBuf> {
    [
        "playwright.config.ts",
        "playwright.config.js",
        "playwright.config.mjs",
        "playwright.config.cjs",
        "playwright.config.mts",
        "playwright.config.cts",
    ]
    .iter()
    .map(|n| root.join(n))
    .filter(|p| p.is_file())
    .collect()
}

pub fn blocks_service_workers(config_text: &str) -> bool {
    regex::Regex::new(r#"serviceWorkers\s*:\s*['"]block['"]"#)
        .map(|re| re.is_match(config_text))
        .unwrap_or(false)
}

async fn check_git(r: &mut Report, needed: bool) {
    match output("git", &["--version"], None)
        .await
        .as_deref()
        .and_then(version)
    {
        Some(t) if t >= (2, 31, 0) => r.ok(format!("git {}", v(t))),
        Some(t) => {
            let msg = format!("git {} is older than 2.31", v(t));
            if needed {
                r.fail(msg, "install git 2.31 or later (Git sources pass credentials through GIT_CONFIG_COUNT)");
            } else {
                r.warn(
                    msg,
                    "install git 2.31 or later for Git sources, `impact` and `publish`",
                );
            }
        }
        None if needed => r.fail("git not found", "install git 2.31 or later"),
        None => r.warn(
            "git not found",
            "install git 2.31 or later for Git sources, `impact` and `publish`",
        ),
    }
}

async fn check_node(r: &mut Report) {
    match output("node", &["--version"], None)
        .await
        .as_deref()
        .and_then(version)
    {
        Some(t) if t >= (18, 0, 0) => r.ok(format!("node {}", v(t))),
        Some(t) => r.fail(
            format!("node {} is older than 18", v(t)),
            "install Node.js 18 or later",
        ),
        None => r.fail(
            "node not found",
            "install Node.js 18 or later (https://nodejs.org)",
        ),
    }
}

/// Playwright's version and whether its Chromium is installed, asked from
/// the suite's own folder so its own `@playwright/test` answers.
async fn check_playwright(r: &mut Report, e2e_root: &Path) {
    const PROBE: &str = "try{const pw=require('playwright-core');const p=pw.chromium.executablePath();console.log(JSON.stringify({version:require('playwright-core/package.json').version,path:p,exists:require('fs').existsSync(p)}))}catch(e){console.log(JSON.stringify({error:String(e&&e.message||e)}))}";
    let Some(text) = output("node", &["-e", PROBE], Some(e2e_root)).await else {
        r.warn(
            "Playwright could not be checked",
            "install the suite's dependencies (`npm ci` in the e2e root)",
        );
        return;
    };
    let line = text
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'))
        .unwrap_or("{}");
    let j: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
    if j.get("error").is_some() {
        r.fail(
            format!(
                "@playwright/test is not installed in {}",
                e2e_root.display()
            ),
            "run `npm ci` (or `npm install`) in the e2e root",
        );
        return;
    }
    let ver = j["version"].as_str().unwrap_or("?");
    if j["exists"].as_bool() == Some(true) {
        r.ok(format!("Playwright {ver} with Chromium"));
    } else {
        r.fail(
            format!("Playwright {ver} is installed but its Chromium is not"),
            "run `npx playwright install chromium` in the e2e root (`--with-deps` on Linux CI)",
        );
    }
}

async fn check_python(r: &mut Report, cfg: &Config) {
    let backends: Vec<_> = cfg
        .backends
        .iter()
        .filter(|b| b.runtime == Runtime::Python)
        .collect();
    if backends.is_empty() {
        return;
    }
    let py = if which::which("python").is_ok() {
        "python"
    } else {
        "python3"
    };
    match output(py, &["-c", "import sys, coverage; print(sys.version.split()[0], coverage.__version__)"], Some(&cfg.dir)).await {
        Some(text) => {
            let mut parts = text.split_whitespace();
            let pyv = parts.next().unwrap_or("?").to_string();
            let cov = parts.next().and_then(version);
            match cov {
                Some(c) if c >= (7, 4, 0) => r.ok(format!("{py} {pyv} with coverage.py {}", v(c))),
                Some(c) => r.fail(
                    format!("coverage.py {} is older than 7.4", v(c)),
                    "pip install \"coverage>=7.4\" in the backend's environment",
                ),
                None => r.warn("coverage.py version unknown", "pip install \"coverage>=7.4\""),
            }
        }
        None => r.warn(
            format!("`{py}` on PATH has no coverage.py (the interpreter your start command uses may differ)"),
            "pip install \"coverage>=7.4\" in the Python environment the backend runs in",
        ),
    }
    for b in backends {
        match b.start.as_deref().and_then(python_start_problem) {
            Some(p) => r.fail(
                format!("backend `{}`: {p}", b.name),
                "edit `start` in the config",
            ),
            None => r.ok(format!("backend `{}` runs as one process", b.name)),
        }
    }
}

async fn check_dotnet(r: &mut Report, cfg: &Config) {
    let needed = cfg.backends.iter().any(|b| b.runtime == Runtime::Dotnet)
        || cfg.e2e.runner == rd_config::RunnerKind::Dotnet;
    if !needed {
        return;
    }
    match output("dotnet", &["--version"], None)
        .await
        .as_deref()
        .and_then(version)
    {
        Some(t) if t >= (8, 0, 0) => r.ok(format!(".NET SDK {}", v(t))),
        Some(t) => r.fail(
            format!(".NET SDK {} is older than 8", v(t)),
            "install the .NET SDK 8 or later",
        ),
        None => r.fail(
            "dotnet not found",
            "install the .NET SDK 8 or later (https://dot.net)",
        ),
    }
}

fn check_ports(r: &mut Report, cfg: &Config) {
    for b in &cfg.backends {
        if let Some(p) = b.port {
            match std::net::TcpListener::bind(("127.0.0.1", p)) {
                Ok(_) => r.ok(format!("port {p} for backend `{}` is free", b.name)),
                Err(_) => r.fail(
                    format!("port {p} for backend `{}` is in use", b.name),
                    "stop what listens there, or remove `port` so RelicDig picks a free one",
                ),
            }
        }
    }
    match std::net::TcpListener::bind(("127.0.0.1", 0)) {
        Ok(_) => r.ok("free loopback ports for the gateway, inspector and agents"),
        Err(e) => r.fail(
            format!("cannot open a port on 127.0.0.1: {e}"),
            "check the firewall or sandbox",
        ),
    }
}

/// The per-worker `distDir` for `next dev`, phase-aware so `next start`
/// still reads `.next`.
pub const NEXT_WORKER_RECIPE: &str = "import { PHASE_DEVELOPMENT_SERVER } from 'next/constants'; export default (phase: string) => ({ distDir: phase === PHASE_DEVELOPMENT_SERVER && process.env.RD_WORKER ? `.next-w${process.env.RD_WORKER}` : '.next' });";

/// What a Next.js server or build needs: `(problem, fix)` pairs. `config`
/// is the text of `next.config.*`, `runs` the `next` calls of one start
/// command. `frontend`: its pages are the frontend RelicDig instruments;
/// `measured`: RelicDig measures its server code (a Node backend).
pub fn next_problems(
    config: &str,
    runs: &[NextRun],
    workers: u32,
    frontend: bool,
    measured: bool,
) -> Vec<(String, String)> {
    let has = |c: NextCommand| runs.iter().any(|r| r.command == c);
    let mut out = Vec::new();
    if has(NextCommand::Dev) && workers > 1 && !config.contains("RD_WORKER") {
        out.push((
            format!("run.workers is {workers}, but `next dev` allows one server per folder: the second worker stops with \"Another next dev server is already running\""),
            format!("give each worker its own distDir in next.config: {NEXT_WORKER_RECIPE}"),
        ));
    }
    if frontend && has(NextCommand::Start) && !config.contains("productionBrowserSourceMaps") {
        out.push((
            "`next start` serves browser code with no source maps unless next.config sets productionBrowserSourceMaps, so no frontend block can be counted".to_string(),
            "set `productionBrowserSourceMaps: true` in next.config and run `next build` again".to_string(),
        ));
    }
    let webpack_build = runs
        .iter()
        .any(|r| r.command == NextCommand::Build && r.webpack);
    if measured && webpack_build && !config.contains("serverSourceMaps") {
        out.push((
            "`next build --webpack` writes no source maps for server code unless next.config sets experimental.serverSourceMaps, so no server block can be counted".to_string(),
            "set `experimental: { serverSourceMaps: true }` in next.config".to_string(),
        ));
    }
    out
}

/// A start command that runs Next.js, and the next.config it reads.
struct NextUse {
    runs: Vec<NextRun>,
    config: Option<PathBuf>,
    text: String,
}

/// The `next` calls of `command` run in `cwd` (npm, pnpm, yarn and bun
/// scripts read from package.json), with the config of the folder Next.js
/// runs in, else `fallback`. None when the command does not run Next.js.
fn next_use(command: &str, cwd: &Path, fallback: Option<PathBuf>) -> Option<NextUse> {
    let runs = crate::nextjs::next_runs(command, cwd);
    if runs.is_empty() {
        return None;
    }
    let config = runs
        .iter()
        .find_map(|r| {
            rd_config::NEXT_CONFIG_NAMES
                .iter()
                .map(|n| r.dir.join(n))
                .find(|p| p.is_file())
        })
        .or(fallback);
    let text = config
        .as_deref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    Some(NextUse { runs, config, text })
}

/// The Next.js use of backend `b`'s start command, when it runs on this
/// machine from a local source.
fn backend_next_use(
    cfg: &Config,
    dirs: &BTreeMap<String, PathBuf>,
    b: &rd_config::Backend,
) -> Option<NextUse> {
    if b.docker.is_some() {
        return None;
    }
    let dir = dirs.get(&b.source)?;
    // The frontend's dev server: its next.config when the folder has none.
    let fallback = cfg
        .frontend
        .as_ref()
        .filter(|_| linked_backend(cfg) == Some(b.name.as_str()))
        .and_then(|f| f.next_config(dirs.get(&f.source)?));
    next_use(b.start.as_deref()?, dir, fallback)
}

fn linked_backend(cfg: &Config) -> Option<&str> {
    cfg.frontend
        .as_ref()
        .and_then(|f| f.proxy.as_ref())
        .and_then(|p| p.backend.as_deref())
}

/// Next.js servers RelicDig starts (the frontend's dev server and Node
/// backends) against their next.config.
fn check_next(r: &mut Report, cfg: &Config) {
    let dirs = rd_config::local_source_dirs(cfg);
    let workers = cfg.run.workers;
    let mut problems: Vec<(String, String)> = Vec::new();
    let mut configs: Vec<String> = Vec::new();
    let mut found = false;
    let mut note = |u: &NextUse, frontend: bool, measured: bool| {
        found = true;
        if let Some(c) = &u.config {
            let c = c.display().to_string();
            if !configs.contains(&c) {
                configs.push(c);
            }
        }
        for p in next_problems(&u.text, &u.runs, workers, frontend, measured) {
            if !problems.contains(&p) {
                problems.push(p);
            }
        }
    };
    if let Some(f) = cfg.frontend.as_ref().filter(|f| f.docker.is_none()) {
        let start = f.proxy.as_ref().and_then(|p| p.start.as_deref());
        if let (Some(dir), Some(start)) = (dirs.get(&f.source), start) {
            if let Some(u) = next_use(start, dir, f.next_config(dir)) {
                note(&u, true, false);
            }
        }
    }
    for b in &cfg.backends {
        if let Some(u) = backend_next_use(cfg, &dirs, b) {
            note(
                &u,
                linked_backend(cfg) == Some(b.name.as_str()),
                b.runtime == Runtime::Node,
            );
        }
    }
    if found && problems.is_empty() {
        if configs.is_empty() {
            r.ok("Next.js settings");
        } else {
            r.ok(format!("Next.js settings in {}", configs.join(", ")));
        }
    }
    for (what, fix) in problems {
        r.warn(what, fix);
    }
}

fn check_settings(r: &mut Report, cfg: &Config, e2e_root: &Path) {
    if cfg.frontend.is_some() {
        let configs = playwright_configs(e2e_root);
        let blocked = configs
            .iter()
            .any(|p| std::fs::read_to_string(p).is_ok_and(|t| blocks_service_workers(&t)));
        if cfg.e2e.runner == rd_config::RunnerKind::Playwright && !configs.is_empty() {
            if blocked {
                r.ok("Playwright blocks service workers");
            } else {
                r.warn(
                    "Playwright does not block service workers, which can serve cached scripts without counters",
                    "add `use: { serviceWorkers: 'block' }` to playwright.config",
                );
            }
        }
    }
    if let Some(f) = &cfg.frontend {
        if f.mode == FrontendMode::Proxy && !f.sourcemaps {
            r.warn(
                "frontend.sourcemaps is off in proxy mode: bundled code is matched to your files by block names only",
                "set `frontend.sourcemaps: true` (the default) and let the dev server emit source maps",
            );
        }
    }
    // A Next.js backend whose next.config reads RD_WORKER (the per-worker
    // distDir) keeps its workers apart through the process environment.
    let dirs = rd_config::local_source_dirs(cfg);
    let others: Vec<&rd_config::Backend> = cfg
        .backends
        .iter()
        .filter(|b| !backend_next_use(cfg, &dirs, b).is_some_and(|u| u.text.contains("RD_WORKER")))
        .collect();
    if cfg.run.workers > 1
        && !others.is_empty()
        && !others
            .iter()
            .any(|b| b.env.iter().any(|(_, v)| v.contains("${RD_WORKER}")))
    {
        r.warn(
            format!("run.workers is {} but no backend env uses ${{RD_WORKER}}", cfg.run.workers),
            "give each worker its own database or state, e.g. `env: { DATABASE_URL: \"postgres://localhost/shop_${RD_WORKER}\" }`",
        );
    }
}

async fn check_sources(r: &mut Report, cfg: &Config) {
    for s in &cfg.sources {
        let SourceSpec::Git(g) = &s.spec else {
            continue;
        };
        let kind = crate::gitsrc::kind_of(g.provider);
        let label = format!("source `{}` ({} {})", s.name, kind, g.repo);
        let provider = match crate::gitsrc::client(kind, g.host.as_deref()) {
            Ok(p) => p,
            Err(e) => {
                r.fail(format!("{label}: {e:#}"), "fix `host` in the config");
                continue;
            }
        };
        let store = match crate::gitsrc::store() {
            Ok(s) => s,
            Err(e) => {
                r.fail(format!("{label}: {e:#}"), "see docs/providers.md");
                continue;
            }
        };
        let cred = match crate::gitsrc::credential(&store, provider.as_ref()).await {
            Ok(Some(c)) => c,
            Ok(None) => {
                r.fail(
                    format!("{label}: no credential for {}", provider.endpoints().host),
                    format!(
                        "run `relicdig auth login {kind}` or set RELICDIG_{}_TOKEN",
                        kind.env_name()
                    ),
                );
                continue;
            }
            Err(e) => {
                r.fail(
                    format!("{label}: {e:#}"),
                    format!("run `relicdig auth login {kind}` again"),
                );
                continue;
            }
        };
        let r#ref = g.git_ref.clone().unwrap_or_else(|| "HEAD".into());
        match tokio::time::timeout(
            Duration::from_secs(30),
            provider.resolve_ref(&cred, &g.repo, &r#ref),
        )
        .await
        {
            Ok(Ok(sha)) => {
                r.ok(format!("{label} at {ref} is {}", &sha.0[..sha.0.len().min(12)], ref = r#ref))
            }
            Ok(Err(e)) => r.fail(
                format!("{label}: {e}"),
                "check the repository, the ref and the token's access",
            ),
            Err(_) => r.warn(
                format!("{label}: the provider did not answer within 30 s"),
                "check the network or proxy",
            ),
        }
    }
}

async fn check_docker(r: &mut Report, cfg: &Config) {
    if !crate::docker::uses_docker(cfg) {
        return;
    }
    use rd_collect::docker::{Cli, Compose, checks};
    if let Some(p) = checks::remote_host_problem(std::env::var("DOCKER_HOST").ok().as_deref()) {
        r.fail(p, "unset DOCKER_HOST, or point it at a local engine");
    }
    let cli = match cfg.docker.as_ref().map(|d| d.cli) {
        Some(rd_config::DockerCli::Podman) => Cli::Podman,
        _ => Cli::Docker,
    };
    let program = match Compose::locate(cli) {
        Ok(p) => p,
        Err(_) => {
            r.fail(
                format!("`{}` not found", cli.program()),
                "install Docker with Compose v2 (or Podman with `docker.cli: podman`)",
            );
            return;
        }
    };
    let files = match crate::docker::compose_files(cfg) {
        Ok(f) => f,
        Err(e) => {
            r.fail(
                format!("{e:#}"),
                "list your Compose files in `docker.compose`",
            );
            return;
        }
    };
    for f in &files {
        if let Some(p) = checks::compose_file_problem(f) {
            r.fail(p, "fix the Compose file");
        }
    }
    let c = Compose {
        cli,
        program,
        project: "rd-doctor".into(),
        files,
        cwd: cfg.dir.clone(),
        env: vec![("RD_WORKER".into(), "0".into())],
    };
    match checks::compose_version(&c).await {
        Ok(ver) => match checks::compose_version_problem(&ver, true) {
            Some(p) => r.warn(p, "update Docker Compose"),
            None => r.ok(format!("{} compose {ver}", cli.program())),
        },
        Err(e) => r.fail(format!("{e}"), "install Docker Compose v2"),
    }
    match checks::server_version(&c).await {
        Ok(ver) => r.ok(format!("{} engine {ver}", cli.program())),
        Err(e) => r.fail(
            format!("the container engine is not running: {e}"),
            "start Docker Desktop, the Docker service or the Podman machine",
        ),
    }
    r.ok("coverage.py inside Python images and the source files inside containers are checked when a run starts (they need the images built)");
}

/// Start one stack and stop it again.
async fn check_start(r: &mut Report, global: &Global, yes: bool, out: &Out) {
    let tmp = std::env::temp_dir().join(format!("relicdig-doctor-{}", std::process::id()));
    let attempt = async {
        let project = crate::project::Project::load(global, out, &[]).await?;
        // Backends and the dev server may come from Git sources: the same
        // one-time approval as `relicdig run` before any of them starts.
        crate::approve::check(&project, yes, false, out)?;
        let scan = project.scan()?;
        let agents = crate::embedded::agents_dir()?;
        std::fs::create_dir_all(&tmp)?;
        let originals = Arc::new(rd_gateway::Originals::new(Vec::new()));
        // .NET backends start from their instrumented build, as in a run.
        let dotnet =
            crate::commands::run::build_dotnet_for_check(&project, &scan, &tmp, &agents, out)
                .await?;
        let docker =
            crate::docker::DockerRun::prepare(&project, &scan, "doctor", &tmp, &agents, out)
                .await?;
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let stack = crate::stack::Stack::start(
            &project,
            0,
            &tmp,
            &agents,
            &nonce,
            &dotnet,
            &originals,
            None,
            docker.as_ref(),
            &scan.scanned_sets(&project)?,
        )
        .await?;
        let url = stack.gateway.url();
        stack.stop().await;
        anyhow::Ok(url)
    };
    let result = attempt.await;
    let _ = std::fs::remove_dir_all(&tmp);
    match result {
        Ok(url) => r.ok(format!(
            "the stack starts and stops cleanly (gateway {url})"
        )),
        Err(e) => r.fail(
            format!("the stack did not start: {e:#}"),
            "see the error above; `relicdig run -vv` shows more",
        ),
    }
}

pub async fn run(global: &Global, args: &DoctorArgs, out: &Out) -> Result<Code> {
    let mut r = Report::default();
    let loaded = crate::project::Project::load_config(global);
    let cfg = match loaded {
        Ok((cfg, _)) => {
            r.ok(format!("config {} is valid", cfg.file.display()));
            Some(cfg)
        }
        Err(e) => {
            let not_found = e.chain().any(|c| {
                matches!(
                    c.downcast_ref::<rd_config::ConfigError>(),
                    Some(rd_config::ConfigError::NotFound { .. })
                )
            });
            if not_found && global.config.is_none() {
                r.warn(
                    "no relicdig.yaml here, so only the tools are checked",
                    "run `relicdig init`",
                );
            } else {
                out.error(&format!("{e:#}"), code_of(&e).as_i32());
                return Ok(Code::Usage);
            }
            None
        }
    };
    let needs_git = cfg.as_ref().is_some_and(|c| {
        c.sources
            .iter()
            .any(|s| matches!(s.spec, SourceSpec::Git(_)))
    });
    check_git(&mut r, needs_git).await;
    match &cfg {
        None => {
            check_node(&mut r).await;
        }
        Some(cfg) => {
            let node_needed = cfg.e2e.runner == rd_config::RunnerKind::Playwright
                || cfg.backends.iter().any(|b| b.runtime == Runtime::Node);
            if node_needed {
                check_node(&mut r).await;
            }
            let e2e_root = cfg
                .sources
                .iter()
                .find(|s| s.name == cfg.e2e.source)
                .and_then(|s| match &s.spec {
                    SourceSpec::Local { path } => {
                        Some(rd_config::normalize(&path.join(&cfg.e2e.root)))
                    }
                    SourceSpec::Git(_) => None,
                });
            if cfg.e2e.runner == rd_config::RunnerKind::Playwright {
                if let Some(root) = &e2e_root {
                    check_playwright(&mut r, root).await;
                }
            }
            check_python(&mut r, cfg).await;
            check_dotnet(&mut r, cfg).await;
            check_ports(&mut r, cfg);
            if let Some(root) = &e2e_root {
                check_settings(&mut r, cfg, root);
                check_next(&mut r, cfg);
            }
            check_sources(&mut r, cfg).await;
            check_docker(&mut r, cfg).await;
            if args.start {
                check_start(&mut r, global, args.yes, out).await;
            }
        }
    }

    let fails = r.checks.iter().filter(|c| c.level == Level::Fail).count();
    let warns = r.checks.iter().filter(|c| c.level == Level::Warn).count();
    for c in &r.checks {
        let (mark, level) = match c.level {
            Level::Ok => (out.paint(Style::Green, "✓"), "ok"),
            Level::Warn => (out.paint(Style::Yellow, "!"), "warn"),
            Level::Fail => (out.paint(Style::Red, "✗"), "fail"),
        };
        out.line(&format!("  {mark} {}", c.what));
        if let Some(f) = &c.fix {
            out.line(&format!(
                "      {}",
                out.paint(Style::Dim, &format!("fix: {f}"))
            ));
        }
        out.event(
            "check",
            json!({ "level": level, "what": c.what, "fix": c.fix }),
        );
    }
    let summary = match (fails, warns) {
        (0, 0) => "everything RelicDig needs is in place".to_string(),
        (0, w) => format!("ready, with {}", crate::commands::count(w, "warning")),
        (f, w) => format!(
            "{} to fix{}",
            crate::commands::count(f, "problem"),
            if w > 0 {
                format!(", {}", crate::commands::count(w, "warning"))
            } else {
                String::new()
            }
        ),
    };
    out.result(&summary);
    if !args.start && cfg.is_some() && fails == 0 {
        out.line("      `relicdig doctor --start` also starts the stack once");
    }
    out.event("doctor", json!({ "problems": fails, "warnings": warns }));
    Ok(if fails > 0 {
        Code::Environment
    } else {
        Code::Success
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(version("git version 2.55.0.windows.3"), Some((2, 55, 0)));
        assert_eq!(version("v24.18.0"), Some((24, 18, 0)));
        assert_eq!(version("10.0.100"), Some((10, 0, 100)));
        assert_eq!(version("Docker Compose version 2.31"), Some((2, 31, 0)));
        assert_eq!(version("nothing"), None);
    }

    #[test]
    fn python_start_commands() {
        assert!(python_start_problem("uvicorn app.main:app --port ${PORT} --workers 1").is_none());
        assert!(python_start_problem("uvicorn app:app --reload").is_some());
        assert!(python_start_problem("gunicorn -w 4 app:app").is_some());
        assert!(python_start_problem("uvicorn app:app --workers=2").is_some());
        assert!(python_start_problem("python manage.py runserver --noreload").is_none());
    }

    fn runs(command: &str) -> Vec<NextRun> {
        crate::nextjs::next_runs(command, Path::new("."))
    }

    #[test]
    fn next_settings() {
        let recipe = "distDir: process.env.RD_WORKER ? `.next-w${process.env.RD_WORKER}` : '.next'";
        let dev = runs("npx next dev --port ${PORT}");
        assert!(next_problems("", &dev, 1, true, true).is_empty());
        let p = next_problems("export default {};", &dev, 2, true, true);
        assert_eq!(p.len(), 1);
        assert!(p[0].1.contains("PHASE_DEVELOPMENT_SERVER"), "{}", p[0].1);
        assert!(next_problems(recipe, &runs("npx next dev --webpack"), 4, true, true).is_empty());
        let start = runs("npx next start --port ${PORT}");
        let p = next_problems("export default {};", &start, 1, true, false);
        assert!(p[0].1.contains("productionBrowserSourceMaps: true"));
        assert!(
            next_problems("productionBrowserSourceMaps: true", &start, 3, true, true).is_empty()
        );
        // A Next.js backend that is not the frontend's dev server serves no
        // pages RelicDig instruments.
        assert!(next_problems("export default {};", &start, 1, false, true).is_empty());
        // `next build --webpack` writes server maps only when asked to.
        let build = runs("next build --webpack && next start");
        let p = next_problems("productionBrowserSourceMaps: true", &build, 1, true, true);
        assert_eq!(p.len(), 1);
        assert!(p[0].1.contains("serverSourceMaps: true"), "{}", p[0].1);
        assert!(
            next_problems(
                "experimental: { serverSourceMaps: true }",
                &build,
                1,
                false,
                true
            )
            .is_empty()
        );
        assert!(next_problems("", &runs("next build && next start"), 1, false, true).is_empty());
        assert!(next_problems("", &build, 1, false, false).is_empty());
    }

    /// The config at `dir/relicdig.yaml`, after writing it and the app's
    /// package.json and next.config.ts.
    fn next_project(dir: &Path, yaml: &str, next_config: &str) -> Config {
        for d in ["app", "tests"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::fs::write(
            dir.join("package.json"),
            r#"{ "scripts": { "dev": "next dev", "start": "next start", "build": "next build" } }"#,
        )
        .unwrap();
        std::fs::write(dir.join("next.config.ts"), next_config).unwrap();
        std::fs::write(dir.join("relicdig.yaml"), yaml).unwrap();
        rd_config::load(None, dir, &|_| None).unwrap()
    }

    fn warnings(cfg: &Config) -> Vec<String> {
        let mut r = Report::default();
        check_next(&mut r, cfg);
        check_settings(&mut r, cfg, &cfg.dir.join("tests"));
        r.checks
            .iter()
            .filter(|c| c.level == Level::Warn)
            .map(|c| c.what.clone())
            .collect()
    }

    fn linked(start: &str) -> String {
        format!(
            "version: 1\nrun: {{ workers: 2 }}\nfrontend: {{ root: app, mode: proxy, proxy: {{ backend: next }} }}\nbackend:\n  - {{ name: next, root: app, runtime: node, start: \"{start}\" }}\ne2e: {{ root: tests }}\n"
        )
    }

    /// The critic's case: two workers, an npm script that runs `next dev`,
    /// and a next.config without RD_WORKER.
    #[test]
    fn next_checks_read_package_scripts() {
        let plain = "export default { productionBrowserSourceMaps: true };\n";
        for start in [
            "npm run dev -- --port ${PORT}",
            "npx next dev --port ${PORT}",
            "pnpm dev --port ${PORT}",
            "yarn dev --port ${PORT}",
            "bun run dev --port ${PORT}",
            "next --port ${PORT}",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let cfg = next_project(tmp.path(), &linked(start), plain);
            let w = warnings(&cfg);
            assert!(
                w.iter().any(|w| w.contains("Another next dev server")),
                "{start}: {w:?}"
            );
            // The config does not read RD_WORKER, so the env warning stays.
            assert!(
                w.iter().any(|w| w.contains("no backend env uses")),
                "{start}: {w:?}"
            );
        }
        // `npm start` runs `next start`: browser maps are needed.
        let tmp = tempfile::tempdir().unwrap();
        let cfg = next_project(tmp.path(), &linked("npm start"), "export default {};\n");
        let w = warnings(&cfg);
        assert!(
            w.iter().any(|w| w.contains("productionBrowserSourceMaps")),
            "{w:?}"
        );
        assert!(
            !w.iter().any(|w| w.contains("Another next dev server")),
            "{w:?}"
        );
    }

    /// With the per-worker distDir, neither warning: the recipe reads
    /// RD_WORKER from the process environment, not from `backend.env`.
    #[test]
    fn a_next_backend_with_the_recipe_needs_no_worker_env() {
        let recipe = format!("{NEXT_WORKER_RECIPE}\n");
        for start in [
            "npm run dev -- --port ${PORT}",
            "npx next dev --port ${PORT}",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let cfg = next_project(tmp.path(), &linked(start), &recipe);
            let w = warnings(&cfg);
            assert!(w.is_empty(), "{start}: {w:?}");
        }
        // Another backend without ${RD_WORKER} still gets the warning.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("api")).unwrap();
        let yaml = linked("npm run dev").replace(
            "e2e:",
            "  - { name: api, root: api, runtime: node, start: node api/server.js, routes: [/data] }\ne2e:",
        );
        let cfg = next_project(tmp.path(), &yaml, &recipe);
        let w = warnings(&cfg);
        assert!(w.iter().any(|w| w.contains("no backend env uses")), "{w:?}");
    }

    #[test]
    fn service_worker_setting() {
        assert!(blocks_service_workers(
            "use: { baseURL, serviceWorkers: 'block' }"
        ));
        assert!(blocks_service_workers("serviceWorkers:\"block\""));
        assert!(!blocks_service_workers("serviceWorkers: 'allow'"));
    }
}
