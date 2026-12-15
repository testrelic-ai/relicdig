// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! One isolated stack per worker: the backends under their collectors and a
//! gateway in front of the frontend.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rd_collect::proc::{Proc, Program};
use rd_collect::{
    CollectError, Collector, DotnetApp, DotnetCollector, Launch, NodeCollector, PythonCollector,
    RawBackendCoverage, ScannedSet, ScriptStats, StackCtx,
};
use rd_config::{FrontendMode, Runtime};
use rd_gateway::{BackendRoute, Gateway, GatewayConfig, Originals, ProxyConfig, ServeConfig};

use crate::docker::{DockerRun, DockerStack};
use crate::exit::{Code, fail};
use crate::project::Project;

pub struct BackendInstance {
    pub name: String,
    pub runtime: Runtime,
    pub collector: Box<dyn Collector>,
    pub ctx: StackCtx,
    pub crashes: u32,
}

/// Name a crashed frontend dev server is reported under.
pub const DEV_SERVER: &str = "frontend dev server";

/// The frontend dev server in proxy mode, when RelicDig starts it.
pub struct DevServer {
    command: String,
    cwd: PathBuf,
    env: Vec<(String, String)>,
    upstream: String,
    ready: String,
    timeout: Duration,
    pub log_path: PathBuf,
    proc: Option<Proc>,
    pub crashes: u32,
}

impl DevServer {
    fn spawn(&mut self) -> Result<()> {
        let p = Proc::spawn(
            Program::Shell(&self.command),
            &self.cwd,
            &self.env,
            &self.log_path,
        )
        .map_err(|e| {
            fail(
                Code::Environment,
                format!("cannot start `{}`: {e}", self.command),
            )
        })?;
        self.proc = Some(p);
        Ok(())
    }

    async fn wait_ready(&mut self) -> Result<()> {
        wait_upstream(
            &self.upstream,
            &self.ready,
            self.timeout,
            self.proc.as_mut(),
            &self.log_path,
        )
        .await
    }

    fn alive(&mut self) -> bool {
        self.proc.as_mut().is_none_or(|p| p.exited().is_none())
    }

    async fn stop(&mut self) {
        if let Some(mut p) = self.proc.take() {
            p.kill().await;
        }
    }
}

/// Poll `GET <upstream><ready>` until it answers 2xx.
async fn wait_upstream(
    upstream: &str,
    ready: &str,
    timeout: Duration,
    mut proc: Option<&mut Proc>,
    log: &Path,
) -> Result<()> {
    let started = Instant::now();
    let mut last = None;
    loop {
        if let Some(p) = proc.as_deref_mut() {
            if let Some(status) = p.exited() {
                return Err(fail(
                    Code::Environment,
                    format!(
                        "the frontend dev server exited before it was ready (exit {status}); last log lines:\n{}",
                        rd_collect::log_tail(log, 50)
                    ),
                ));
            }
        }
        match rd_gateway::upstream_status(upstream, ready).await {
            Some(s) if (200..300).contains(&s) => return Ok(()),
            s => last = s.or(last),
        }
        if started.elapsed() > timeout {
            let seen = match last {
                Some(s) => format!("it answered {s}"),
                None => "nothing answered".into(),
            };
            let tail = if proc.is_some() {
                format!("; last log lines:\n{}", rd_collect::log_tail(log, 50))
            } else if !log.as_os_str().is_empty() {
                // `frontend.proxy.backend`: the backend's log.
                format!(
                    "; last lines of the backend's log:\n{}",
                    rd_collect::log_tail(log, 50)
                )
            } else {
                " (no `frontend.proxy.start`, so it must already be running)".into()
            };
            return Err(fail(
                Code::Environment,
                format!(
                    "the frontend dev server at {upstream} did not answer {ready} with a 2xx within {}s ({seen}){tail}",
                    timeout.as_secs()
                ),
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

pub struct Stack {
    pub worker: u32,
    /// The gateway's per-run secret, part of every private endpoint path.
    pub nonce: String,
    pub gateway: Gateway,
    pub backends: Vec<BackendInstance>,
    pub dev_server: Option<DevServer>,
    /// This worker's Compose project, when services run in Docker.
    pub docker: Option<DockerStack>,
}

/// Refuse features that later milestones deliver, before anything starts.
pub fn check_supported(project: &Project) -> Result<()> {
    crate::docker::check_supported(project)
}

/// Next.js sends usage data from the processes RelicDig starts unless told not
/// to; a user's own setting wins.
fn no_telemetry(env: &mut Vec<(String, String)>) {
    const KEY: &str = "NEXT_TELEMETRY_DISABLED";
    if !env.iter().any(|(k, _)| k == KEY) && std::env::var_os(KEY).is_none() {
        env.push((KEY.to_string(), "1".to_string()));
    }
}

fn collect_error_code(e: &CollectError) -> Code {
    match e {
        CollectError::ToolMissing(_) | CollectError::Requirement(_) => Code::Environment,
        _ => Code::Environment,
    }
}

impl Stack {
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        project: &Project,
        worker: u32,
        logs: &Path,
        agents_dir: &Path,
        nonce: &str,
        dotnet: &[DotnetApp],
        originals: &Arc<Originals>,
        fixture: Option<tokio::sync::mpsc::Sender<rd_gateway::FixtureRequest>>,
        docker_run: Option<&DockerRun>,
        scanned: &HashMap<String, Arc<ScannedSet>>,
    ) -> Result<Stack> {
        let cfg = &project.cfg;
        // `frontend.proxy.backend`: that backend is the dev server.
        let linked = cfg
            .frontend
            .as_ref()
            .filter(|f| f.mode == FrontendMode::Proxy && f.docker.is_none())
            .and_then(|f| f.proxy.as_ref())
            .and_then(|p| p.backend.clone());

        // Docker: this worker's Compose project; its collectors attach below.
        let mut docker = match docker_run {
            Some(run) => Some(DockerStack::up(run, worker, logs).await?),
            None => None,
        };

        // Proxy mode: start the dev server first, so it warms up while the
        // backends start.
        let mut dev_server = None;
        let mut proxy = None;
        if let Some(d) = docker.as_ref() {
            proxy = d.frontend_proxy(project, originals)?;
        }
        if let Some(f) = cfg
            .frontend
            .as_ref()
            .filter(|f| f.mode == FrontendMode::Proxy && f.docker.is_none() && linked.is_none())
        {
            let p = f
                .proxy
                .as_ref()
                .ok_or_else(|| fail(Code::Usage, "proxy mode needs `frontend.proxy.upstream`"))?;
            let raw_upstream = p
                .upstream
                .as_deref()
                .ok_or_else(|| fail(Code::Usage, "proxy mode needs `frontend.proxy.upstream`"))?;
            let needs_port = raw_upstream.contains("${PORT}")
                || p.start.as_deref().is_some_and(|s| s.contains("${PORT}"));
            let port = if needs_port {
                Some(rd_collect::free_port().context("no free port for the dev server")?)
            } else {
                None
            };
            let upstream = rd_config::fill_runtime(raw_upstream, port, worker);
            let source_dir = project.source_dir(&f.source)?.to_path_buf();
            if let Some(cmd) = &p.start {
                let mut env = vec![
                    ("RD_WORKER".to_string(), worker.to_string()),
                    // Dev servers that open a browser by default (Create React App) must not.
                    ("BROWSER".to_string(), "none".to_string()),
                ];
                if let Some(port) = port {
                    env.push(("PORT".to_string(), port.to_string()));
                }
                no_telemetry(&mut env);
                let mut dev = DevServer {
                    command: rd_config::fill_runtime(cmd, port, worker),
                    cwd: source_dir.clone(),
                    env,
                    upstream: upstream.clone(),
                    ready: p.ready.clone(),
                    timeout: Duration::from_secs(p.ready_timeout_s),
                    log_path: logs.join(format!("frontend-w{worker}.log")),
                    proc: None,
                    crashes: 0,
                };
                dev.spawn()?;
                dev_server = Some(dev);
            }
            proxy = Some((
                ProxyConfig {
                    upstream,
                    source: f.source.clone(),
                    root: rd_config::normalize(&source_dir.join(&f.root)),
                    source_dir,
                    sourcemaps: f.sourcemaps,
                    keep_devtools_maps: f.keep_devtools_maps,
                    originals: originals.clone(),
                    path_map: Vec::new(),
                    linked_backend: None,
                },
                p.ready.clone(),
                Duration::from_secs(p.ready_timeout_s),
            ));
        }

        let mut backends = Vec::new();
        let mut routes = Vec::new();
        for b in &cfg.backends {
            // In Docker the gateway talks to a relay in front of the published port.
            let mut in_docker = docker.as_ref().and_then(|d| d.collector(b));
            let port = match (&in_docker, b.port) {
                (Some((_, relay)), _) => *relay,
                (None, Some(p)) => p,
                (None, None) => rd_collect::free_port().context("no free port for the backend")?,
            };
            let source_dir = project.source_dir(&b.source)?.to_path_buf();
            let mut collector: Box<dyn Collector> = if let Some((c, _)) = in_docker.take() {
                c
            } else if b.runtime == Runtime::Dotnet {
                let app = dotnet.iter().find(|a| a.name == b.name).ok_or_else(|| {
                    fail(Code::Usage, format!("backend `{}` was not built", b.name))
                })?;
                Box::new(DotnetCollector::new(app.clone()))
            } else if b.runtime == Runtime::Python {
                let cmd = b.start.as_deref().ok_or_else(|| {
                    fail(
                        Code::Usage,
                        format!("Python backend `{}` has no start command", b.name),
                    )
                })?;
                Box::new(PythonCollector::new(rd_config::fill_runtime(
                    cmd,
                    Some(port),
                    worker,
                )))
            } else {
                let launch = match (&b.entry, &b.start) {
                    (Some(entry), _) => {
                        Launch::Entry(rd_config::normalize(&source_dir.join(entry)))
                    }
                    (None, Some(cmd)) => {
                        Launch::Start(rd_config::fill_runtime(cmd, Some(port), worker))
                    }
                    (None, None) => {
                        return Err(fail(
                            Code::Usage,
                            format!("backend `{}` has no entry or start", b.name),
                        ));
                    }
                };
                Box::new(NodeCollector::new(launch))
            };
            let mut env: Vec<(String, String)> = b
                .env
                .iter()
                .map(|(k, v)| (k.clone(), rd_config::fill_runtime(v, Some(port), worker)))
                .collect();
            no_telemetry(&mut env);
            let ctx = StackCtx {
                name: b.name.clone(),
                worker,
                app_port: port,
                cwd: source_dir,
                root: project.backend_root(b)?,
                env,
                log_path: logs.join(format!("backend-{}-w{worker}.log", b.name)),
                agents_dir: agents_dir.to_path_buf(),
                ready_timeout: Duration::from_secs(b.ready_timeout_s),
                process: b.process.clone(),
                files: scanned.get(&b.name).cloned().unwrap_or_default(),
            };
            collector.start(&ctx).await.map_err(|e| {
                let code = collect_error_code(&e);
                fail(code, format!("backend `{}` did not start: {e}", b.name))
            })?;
            routes.push(BackendRoute {
                name: b.name.clone(),
                prefixes: b.routes.clone(),
                upstream: SocketAddr::from(([127, 0, 0, 1], port)),
            });
            backends.push(BackendInstance {
                name: b.name.clone(),
                runtime: b.runtime,
                collector,
                ctx,
                crashes: 0,
            });
        }

        if let Some(d) = docker.as_mut() {
            d.finish().await?;
        }

        // A backend that is the dev server: the gateway fronts its port. It
        // started above, before the gateway, so the proxy can wait for it.
        if let (Some(name), Some(f)) = (&linked, &cfg.frontend) {
            let p = f.proxy.as_ref().ok_or_else(|| {
                fail(
                    Code::Usage,
                    "`frontend.proxy.backend` needs `frontend.proxy`",
                )
            })?;
            let route = routes.iter().find(|r| r.name == *name).ok_or_else(|| {
                fail(
                    Code::Usage,
                    format!("`frontend.proxy.backend` names `{name}`, which is not a backend"),
                )
            })?;
            let source_dir = project.source_dir(&f.source)?.to_path_buf();
            // Requests through the frontend proxy count as that backend's: in
            // flight for the settle window, and in the test's `requests`.
            proxy = Some((
                ProxyConfig {
                    upstream: format!("http://127.0.0.1:{}", route.upstream.port()),
                    source: f.source.clone(),
                    root: rd_config::normalize(&source_dir.join(&f.root)),
                    source_dir,
                    sourcemaps: f.sourcemaps,
                    keep_devtools_maps: f.keep_devtools_maps,
                    originals: originals.clone(),
                    // A backend in Docker serves maps with container paths.
                    path_map: docker
                        .as_ref()
                        .map(|d| d.path_map_of(name))
                        .unwrap_or_default(),
                    linked_backend: Some(name.clone()),
                },
                p.ready.clone(),
                Duration::from_secs(p.ready_timeout_s),
            ));
        }

        let mut gcfg = GatewayConfig::new(nonce.to_string());
        gcfg.host = project.gateway_host;
        if let Some((p, ready, timeout)) = proxy {
            let linked_log = linked
                .as_ref()
                .and_then(|n| backends.iter().find(|b| b.name == *n))
                .map(|b| b.ctx.log_path.clone())
                .unwrap_or_default();
            match dev_server.as_mut() {
                Some(dev) => dev.wait_ready().await?,
                None => wait_upstream(&p.upstream, &ready, timeout, None, &linked_log).await?,
            }
            gcfg.proxy = Some(p);
        } else if let Some(f) = &cfg.frontend {
            let source_dir: PathBuf = project.source_dir(&f.source)?.to_path_buf();
            gcfg.serve = Some(ServeConfig {
                dir: rd_config::normalize(&source_dir.join(&f.serve_dir)),
                index: f.index.clone(),
                source: f.source.clone(),
                root: rd_config::normalize(&source_dir.join(&f.root)),
                source_dir,
            });
        }
        gcfg.backends = routes;
        gcfg.fixture = fixture;
        let gateway = Gateway::start(gcfg).await.map_err(|e| {
            let code = match e {
                rd_gateway::GatewayError::Upstream(_) => Code::Usage,
                _ => Code::Environment,
            };
            fail(code, e.to_string())
        })?;
        Ok(Stack {
            worker,
            nonce: nonce.to_string(),
            gateway,
            backends,
            dev_server,
            docker,
        })
    }

    /// The log of a backend or of the dev server, by the name `crashed` gives.
    pub fn log_of(&self, name: &str) -> PathBuf {
        if let Some(log) = self
            .docker
            .as_ref()
            .filter(|_| name == DEV_SERVER)
            .and_then(DockerStack::frontend_log)
        {
            return log;
        }
        if name == DEV_SERVER {
            return self
                .dev_server
                .as_ref()
                .map(|d| d.log_path.clone())
                .unwrap_or_default();
        }
        self.backends
            .iter()
            .find(|b| b.name == name)
            .map(|b| b.ctx.log_path.clone())
            .unwrap_or_default()
    }

    /// Count a crash; returns how many this process has had.
    pub fn note_crash(&mut self, name: &str) -> u32 {
        if let Some(d) = self
            .docker
            .as_mut()
            .filter(|d| name == DEV_SERVER && d.has_frontend())
        {
            return d.note_frontend_crash();
        }
        if name == DEV_SERVER {
            return self.dev_server.as_mut().map_or(0, |d| {
                d.crashes += 1;
                d.crashes
            });
        }
        self.backends
            .iter_mut()
            .find(|b| b.name == name)
            .map_or(0, |b| {
                b.crashes += 1;
                b.crashes
            })
    }

    /// Zero every backend's counters.
    pub async fn reset(&mut self) -> std::result::Result<(), (String, CollectError)> {
        for b in &mut self.backends {
            b.collector.reset().await.map_err(|e| (b.name.clone(), e))?;
        }
        Ok(())
    }

    /// Read every backend's counters since the last reset.
    pub async fn snapshot(
        &mut self,
    ) -> std::result::Result<Vec<(String, RawBackendCoverage)>, (String, CollectError)> {
        let mut out = Vec::new();
        for b in &mut self.backends {
            let cov = b
                .collector
                .snapshot()
                .await
                .map_err(|e| (b.name.clone(), e))?;
            out.push((b.name.clone(), cov));
        }
        Ok(out)
    }

    /// Script counts of each Node backend's collector, for the run's warnings.
    pub fn script_stats(&self) -> Vec<(String, ScriptStats)> {
        self.backends
            .iter()
            .filter(|b| b.runtime == Runtime::Node)
            .map(|b| (b.name.clone(), b.collector.script_stats()))
            .collect()
    }

    /// Names of backends (and the dev server) whose process died.
    pub fn crashed(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for b in &mut self.backends {
            if !b.collector.healthy() {
                out.push(b.name.clone());
            }
        }
        if let Some(d) = self.dev_server.as_mut() {
            if !d.alive() {
                out.push(DEV_SERVER.to_string());
            }
        }
        if self.docker.as_ref().is_some_and(|d| !d.frontend_alive()) {
            out.push(DEV_SERVER.to_string());
        }
        out
    }

    /// Restart one backend (or the dev server) on the same port.
    pub async fn restart(&mut self, name: &str) -> anyhow::Result<()> {
        if let Some(d) = self
            .docker
            .as_mut()
            .filter(|d| name == DEV_SERVER && d.has_frontend())
        {
            return d.restart_frontend().await;
        }
        if name == DEV_SERVER {
            if let Some(d) = self.dev_server.as_mut() {
                d.stop().await;
                d.spawn()?;
                d.wait_ready().await?;
            }
            return Ok(());
        }
        if let Some(b) = self.backends.iter_mut().find(|b| b.name == name) {
            let _ = b.collector.stop().await;
            b.collector.start(&b.ctx).await?;
        }
        Ok(())
    }

    pub async fn stop(mut self) {
        for b in &mut self.backends {
            let _ = b.collector.stop().await;
        }
        if let Some(d) = self.dev_server.as_mut() {
            d.stop().await;
        }
        if let Some(d) = self.docker.take() {
            d.stop().await;
        }
        self.gateway.shutdown().await;
    }
}
