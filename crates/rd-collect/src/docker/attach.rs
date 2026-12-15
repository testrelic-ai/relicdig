// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Collectors that attach to a Compose service instead of starting a process.
//!
//! The first `start` attaches to the container Compose started; a later one
//! (after a crash) restarts the service first. Both wait for the published
//! inspector or agent port, switch coverage on and wait until the app answers
//! HTTP on its published port. Script URLs and file paths from inside the
//! container go through the [`PathMap`] before correlation.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::pathmap::{PathMap, clean_posix, container_path};
use crate::cdp::{Cdp, http_get_local};
use crate::maps::Paths;
use crate::node::{Scripts, is_under, outside_node_modules, switch_on, take_scripts};
use crate::python::{agent_ask, agent_call, early_exit, lines_from_snapshot};
use crate::{CollectError, Collector, RawBackendCoverage, Result, ScriptStats, StackCtx};

/// What `docker inspect` says about a container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerState {
    pub running: bool,
    /// `created`, `running`, `restarting`, `exited`, `dead`, ...
    pub status: String,
    pub exit_code: i64,
    /// Changes every time the container starts: it identifies one run of it.
    pub started_at: String,
}

impl ContainerState {
    /// Stopped for good (not starting or restarting).
    pub fn ended(&self) -> bool {
        !self.running && matches!(self.status.as_str(), "exited" | "dead")
    }
}

/// The container engine, as the attach collectors need it. Implemented by
/// [`super::ComposeEngine`]; tests use a fake over local processes.
#[async_trait]
pub trait Engine: Send + Sync + std::fmt::Debug {
    /// The host port `port` of the service is published on, once it is.
    async fn published(&self, service: &str, port: u16) -> Result<Option<u16>>;
    /// The service's container, or `None` when it has none.
    async fn state(&self, service: &str) -> Result<Option<ContainerState>>;
    /// The same, without async (for `healthy()`); `Err` when the engine
    /// could not be asked.
    fn state_now(&self, service: &str) -> Result<Option<ContainerState>>;
    /// Restart the service's container (after a crash).
    async fn restart(&self, service: &str) -> Result<()>;
    /// The last `tail` lines the service logged.
    async fn logs(&self, service: &str, tail: usize) -> String;
}

/// One backend service a collector attaches to.
#[derive(Debug, Clone)]
pub struct Target {
    pub engine: Arc<dyn Engine>,
    pub service: String,
    /// The port the app listens on inside the container.
    pub app_port: u16,
    /// Container paths to repository paths.
    pub map: PathMap,
    /// The relay in front of the app forwards to this host port; the
    /// collector updates it whenever the container (re)starts.
    pub app_host_port: Arc<AtomicU16>,
}

/// `ws://0.0.0.0:9229/<id>` (as the inspector inside the container sees
/// itself) -> `ws://127.0.0.1:<published>/<id>`.
pub fn rewrite_ws(url: &str, port: u16) -> Option<String> {
    let rest = url.strip_prefix("ws://")?;
    let path = rest.find('/').map_or("/", |i| &rest[i..]);
    Some(format!("ws://127.0.0.1:{port}{path}"))
}

/// True once something answers HTTP on `127.0.0.1:<port>`, whatever the
/// status. A published port accepts connections even when nothing listens
/// inside the container, so a TCP connect proves nothing.
pub async fn http_answers(port: u16) -> bool {
    let work = async {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .ok()?;
        s.write_all(
            format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .ok()?;
        let mut buf = [0u8; 5];
        s.read_exact(&mut buf).await.ok()?;
        Some(&buf == b"HTTP/")
    };
    tokio::time::timeout(Duration::from_secs(3), work)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// The service's state, failing when its container has stopped.
async fn alive_or_ended(t: &Target, ctx: &StackCtx) -> Result<Option<ContainerState>> {
    let state = t.engine.state(&t.service).await?;
    if let Some(s) = state.as_ref().filter(|s| s.ended()) {
        return Err(CollectError::EarlyExit {
            status: s.exit_code.to_string(),
            tail: tail(t, ctx).await,
        });
    }
    Ok(state)
}

async fn tail(t: &Target, _ctx: &StackCtx) -> String {
    t.engine.logs(&t.service, 50).await
}

fn timeout_error(t: &Target, ctx: &StackCtx, what: String, tail: String) -> CollectError {
    CollectError::Timeout {
        secs: ctx.ready_timeout.as_secs(),
        what: format!("service `{}`: {what}", t.service),
        tail,
    }
}

/// Restart (unless this is the first start), then wait until the container
/// runs and both ports are published: `(agent host port, app host port,
/// start time)`.
async fn bring_up(
    t: &Target,
    ctx: &StackCtx,
    agent_port: u16,
    restart: bool,
) -> Result<(u16, u16, String)> {
    if restart {
        t.engine.restart(&t.service).await?;
    }
    let started = Instant::now();
    loop {
        if let Some(s) = alive_or_ended(t, ctx).await? {
            if s.running {
                let agent = t.engine.published(&t.service, agent_port).await?;
                let app = t.engine.published(&t.service, t.app_port).await?;
                if let (Some(a), Some(p)) = (agent, app) {
                    return Ok((a, p, s.started_at));
                }
            }
        }
        if started.elapsed() > ctx.ready_timeout {
            return Err(timeout_error(
                t,
                ctx,
                format!(
                    "ports {agent_port} and {} were not published on 127.0.0.1",
                    t.app_port
                ),
                tail(t, ctx).await,
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Wait until the app answers HTTP on its published port.
async fn wait_for_app(t: &Target, ctx: &StackCtx, app: u16, started: Instant) -> Result<()> {
    loop {
        if http_answers(app).await {
            return Ok(());
        }
        alive_or_ended(t, ctx).await?;
        if started.elapsed() > ctx.ready_timeout {
            return Err(timeout_error(
                t,
                ctx,
                format!(
                    "nothing answered HTTP on port {} (published on 127.0.0.1:{app}); the app must listen on 0.0.0.0:{} inside the container",
                    t.app_port, t.app_port
                ),
                tail(t, ctx).await,
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// True while the container is the one we attached to and runs. A failure
/// to ask the engine counts as healthy, so a slow CLI never restarts a stack.
fn container_ok(t: &Target, started_at: Option<&String>) -> bool {
    match t.engine.state_now(&t.service) {
        Ok(Some(s)) => s.running && Some(&s.started_at) == started_at,
        Ok(None) => false,
        Err(_) => true,
    }
}

/// Node in a container: V8 precise coverage through the published inspector.
pub struct DockerNodeCollector {
    target: Target,
    cdp: Option<Cdp>,
    scripts: Scripts,
    root: PathBuf,
    started_at: Option<String>,
    attached: bool,
}

impl std::fmt::Debug for DockerNodeCollector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DockerNodeCollector")
            .field("service", &self.target.service)
            .finish()
    }
}

impl DockerNodeCollector {
    pub fn new(target: Target) -> DockerNodeCollector {
        DockerNodeCollector {
            target,
            cdp: None,
            scripts: Scripts::default(),
            root: PathBuf::new(),
            started_at: None,
            attached: false,
        }
    }

    async fn wait_for_inspector(
        &self,
        ctx: &StackCtx,
        port: u16,
        started: Instant,
    ) -> Result<String> {
        loop {
            if let Ok(body) = http_get_local(port, "/json/list").await {
                if let Ok(Value::Array(targets)) = serde_json::from_str::<Value>(&body) {
                    if let Some(ws) = targets
                        .iter()
                        .find_map(|t| t["webSocketDebuggerUrl"].as_str())
                    {
                        return rewrite_ws(ws, port).ok_or_else(|| {
                            CollectError::Protocol(format!("unexpected inspector URL `{ws}`"))
                        });
                    }
                }
            }
            alive_or_ended(&self.target, ctx).await?;
            if started.elapsed() > ctx.ready_timeout {
                return Err(timeout_error(
                    &self.target,
                    ctx,
                    format!(
                        "no inspector on port {} (published on 127.0.0.1:{port}); is NODE_OPTIONS replaced by the image's entrypoint, or does the app's main file lie outside {}?",
                        super::INSPECT_PORT,
                        ctx.root.display()
                    ),
                    tail(&self.target, ctx).await,
                ));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

#[async_trait]
impl Collector for DockerNodeCollector {
    async fn start(&mut self, ctx: &StackCtx) -> Result<()> {
        self.root = ctx.root.clone();
        self.scripts.restart(ctx.files.clone());
        let restart = std::mem::replace(&mut self.attached, true);
        let (inspector, app, started_at) =
            bring_up(&self.target, ctx, super::INSPECT_PORT, restart).await?;
        let started = Instant::now();
        let ws = self.wait_for_inspector(ctx, inspector, started).await?;
        tracing::info!(service = %self.target.service, inspector, app, "attaching to the Node inspector in the container");
        let cdp = Cdp::connect(&ws).await?;
        switch_on(&cdp).await?;
        self.cdp = Some(cdp);
        wait_for_app(&self.target, ctx, app, started).await?;
        self.target.app_host_port.store(app, Ordering::SeqCst);
        // Drop the start-up counters (and our own readiness request).
        self.cdp
            .as_ref()
            .ok_or(CollectError::NotRunning)?
            .call("Profiler.takePreciseCoverage", json!({}))
            .await?;
        self.started_at = Some(started_at);
        Ok(())
    }

    async fn reset(&mut self) -> Result<()> {
        self.cdp
            .as_ref()
            .ok_or(CollectError::NotRunning)?
            .call("Profiler.takePreciseCoverage", json!({}))
            .await?;
        Ok(())
    }

    async fn snapshot(&mut self) -> Result<RawBackendCoverage> {
        let cdp = self.cdp.as_ref().ok_or(CollectError::NotRunning)?;
        let (map, root) = (&self.target.map, &self.root);
        let locate = |url: &str| {
            let host = map.to_host(&container_path(url)?)?;
            (is_under(&host, root) && outside_node_modules(&host)).then_some(host)
        };
        // Map files and the sources they name are container paths too.
        let script = |url: &str| map.to_host(&container_path(url)?);
        let absolute = |p: &str| {
            p.starts_with('/')
                .then(|| map.to_host(&clean_posix(p)))
                .flatten()
        };
        let paths = Paths {
            script: &script,
            absolute: &absolute,
        };
        let scripts = take_scripts(cdp, &mut self.scripts, &locate, &paths).await?;
        Ok(RawBackendCoverage::V8 { scripts })
    }

    fn script_stats(&self) -> ScriptStats {
        self.scripts.stats()
    }

    fn healthy(&mut self) -> bool {
        let session = self
            .cdp
            .as_ref()
            .is_some_and(|c| !c.is_closed() && !c.is_exiting());
        session && container_ok(&self.target, self.started_at.as_ref())
    }

    async fn stop(&mut self) -> Result<()> {
        // Closing the session lets a crashed app (waiting for the debugger) exit.
        if let Some(cdp) = self.cdp.take() {
            cdp.close();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(())
    }
}

/// Python in a container: coverage.py through the published agent port.
pub struct DockerPythonCollector {
    target: Target,
    token: String,
    agent: u16,
    root: PathBuf,
    started_at: Option<String>,
    attached: bool,
}

impl std::fmt::Debug for DockerPythonCollector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the token.
        f.debug_struct("DockerPythonCollector")
            .field("service", &self.target.service)
            .finish()
    }
}

impl DockerPythonCollector {
    /// `token` is the `RELICDIG_TOKEN` the container got.
    pub fn new(target: Target, token: String) -> DockerPythonCollector {
        DockerPythonCollector {
            target,
            token,
            agent: 0,
            root: PathBuf::new(),
            started_at: None,
            attached: false,
        }
    }

    /// Like [`alive_or_ended`], but a stop with the agent's "needs coverage"
    /// exit code (or its message) is a missing requirement.
    async fn check(&self, ctx: &StackCtx) -> Result<()> {
        match alive_or_ended(&self.target, ctx).await {
            Err(CollectError::EarlyExit { status, tail }) => Err(early_exit(status, tail)),
            Err(e) => Err(e),
            Ok(_) => Ok(()),
        }
    }
}

#[async_trait]
impl Collector for DockerPythonCollector {
    async fn start(&mut self, ctx: &StackCtx) -> Result<()> {
        self.root = ctx.root.clone();
        let restart = std::mem::replace(&mut self.attached, true);
        let (agent, app, started_at) =
            match bring_up(&self.target, ctx, super::AGENT_PORT, restart).await {
                Err(CollectError::EarlyExit { status, tail }) => {
                    return Err(early_exit(status, tail));
                }
                r => r?,
            };
        self.agent = agent;
        let started = Instant::now();
        loop {
            if let Ok((200, body)) = agent_call(agent, &self.token, "GET", "/health").await {
                tracing::info!(service = %self.target.service, health = %body.trim(), "python agent in the container ready");
                break;
            }
            self.check(ctx).await?;
            if started.elapsed() > ctx.ready_timeout {
                return Err(timeout_error(
                    &self.target,
                    ctx,
                    format!(
                        "RelicDig's Python agent did not answer on port {} (published on 127.0.0.1:{agent}). It starts in the process that imports code from {}: check that the image runs Python without -I or -E and that PYTHONPATH reaches it",
                        super::AGENT_PORT,
                        ctx.root.display()
                    ),
                    tail(&self.target, ctx).await,
                ));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        match wait_for_app(&self.target, ctx, app, started).await {
            Err(CollectError::EarlyExit { status, tail }) => return Err(early_exit(status, tail)),
            r => r?,
        }
        self.target.app_host_port.store(app, Ordering::SeqCst);
        self.started_at = Some(started_at);
        // Drop the start-up coverage: imports, module-level code, our ready check.
        self.reset().await
    }

    async fn reset(&mut self) -> Result<()> {
        agent_ask(self.agent, &self.token, "POST", "/reset")
            .await
            .map(|_| ())
    }

    async fn snapshot(&mut self) -> Result<RawBackendCoverage> {
        let body = agent_ask(self.agent, &self.token, "GET", "/snapshot").await?;
        let (map, root) = (&self.target.map, &self.root);
        let files = lines_from_snapshot(&body, &|path| {
            let host = map.to_host(path)?;
            is_under(&host, root).then_some(host)
        })?;
        Ok(RawBackendCoverage::Lines { files })
    }

    fn healthy(&mut self) -> bool {
        container_ok(&self.target, self.started_at.as_ref())
    }

    async fn stop(&mut self) -> Result<()> {
        Ok(())
    }
}
