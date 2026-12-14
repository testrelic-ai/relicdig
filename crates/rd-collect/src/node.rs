// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Node collector: V8 precise coverage over the inspector protocol.
//!
//! Coverage is switched on *before* user code runs (`--inspect-brk`, then
//! `Profiler.startPreciseCoverage`, then `Runtime.runIfWaitingForDebugger`),
//! otherwise lazily compiled functions get no counters. The start-up counters
//! are discarded once the app port accepts connections.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::cdp::{Cdp, http_get_local};
use crate::proc::{Proc, Program};
use crate::{
    CollectError, Collector, RawBackendCoverage, Result, StackCtx, V8Function, V8Script, free_port,
    log_tail,
};

/// How the backend is started.
#[derive(Debug, Clone)]
pub enum Launch {
    /// `node --inspect-brk=127.0.0.1:<port> <entry>`.
    Entry(PathBuf),
    /// Any command; the MIT bootloader opens the inspector in the right process.
    Start(String),
}

pub struct NodeCollector {
    launch: Launch,
    proc: Option<Proc>,
    cdp: Option<Cdp>,
    root: PathBuf,
    sources: HashMap<String, String>,
}

impl std::fmt::Debug for NodeCollector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeCollector")
            .field("launch", &self.launch)
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScriptCoverage {
    script_id: String,
    url: String,
    functions: Vec<V8Function>,
}

/// `file:///...` or a plain absolute path.
pub fn url_to_path(url: &str) -> Option<PathBuf> {
    if url.starts_with("file://") {
        url::Url::parse(url).ok()?.to_file_path().ok()
    } else {
        let p = Path::new(url);
        p.is_absolute().then(|| p.to_path_buf())
    }
}

fn key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

/// `--require "<path>"` for NODE_OPTIONS. Node reads backslashes there as
/// escapes, so Windows paths use forward slashes (which Node accepts).
pub fn node_options_require(path: &Path) -> String {
    let p = path
        .display()
        .to_string()
        .replace('\\', "/")
        .replace('"', "\\\"");
    format!("--require \"{p}\"")
}

/// True when `path` is inside `root`.
pub fn is_under(path: &Path, root: &Path) -> bool {
    let (p, r) = (key(path), key(root));
    let r = r.trim_end_matches('/');
    p.starts_with(&format!("{r}/"))
}

impl NodeCollector {
    pub fn new(launch: Launch) -> NodeCollector {
        NodeCollector {
            launch,
            proc: None,
            cdp: None,
            root: PathBuf::new(),
            sources: HashMap::new(),
        }
    }

    fn cdp(&self) -> Result<&Cdp> {
        self.cdp.as_ref().ok_or(CollectError::NotRunning)
    }

    async fn wait_for_inspector(&mut self, port: u16, ctx: &StackCtx) -> Result<String> {
        let started = Instant::now();
        loop {
            if let Some(status) = self.proc.as_mut().and_then(Proc::exited) {
                return Err(CollectError::EarlyExit {
                    status,
                    tail: log_tail(&ctx.log_path, 50),
                });
            }
            if let Ok(body) = http_get_local(port, "/json/list").await {
                if let Ok(Value::Array(targets)) = serde_json::from_str::<Value>(&body) {
                    if let Some(ws) = targets
                        .iter()
                        .find_map(|t| t["webSocketDebuggerUrl"].as_str())
                    {
                        return Ok(ws.to_string());
                    }
                }
            }
            if started.elapsed() > ctx.ready_timeout {
                return Err(CollectError::Timeout {
                    secs: ctx.ready_timeout.as_secs(),
                    what: format!("no inspector on 127.0.0.1:{port}"),
                    tail: log_tail(&ctx.log_path, 50),
                });
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn wait_for_app(&mut self, ctx: &StackCtx) -> Result<()> {
        let started = Instant::now();
        loop {
            if let Some(status) = self.proc.as_mut().and_then(Proc::exited) {
                return Err(CollectError::EarlyExit {
                    status,
                    tail: log_tail(&ctx.log_path, 50),
                });
            }
            if tokio::net::TcpStream::connect(("127.0.0.1", ctx.app_port))
                .await
                .is_ok()
            {
                return Ok(());
            }
            if started.elapsed() > ctx.ready_timeout {
                return Err(CollectError::Timeout {
                    secs: ctx.ready_timeout.as_secs(),
                    what: format!(
                        "nothing listens on 127.0.0.1:{} (does the app read PORT?)",
                        ctx.app_port
                    ),
                    tail: log_tail(&ctx.log_path, 50),
                });
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// Switch precise coverage on, then let the app run: it waits for us under
/// `--inspect-brk` or the bootloader. Also used by the Docker collector.
pub(crate) async fn switch_on(cdp: &Cdp) -> Result<()> {
    cdp.call("Profiler.enable", json!({})).await?;
    cdp.call(
        "Profiler.startPreciseCoverage",
        json!({ "callCount": true, "detailed": true }),
    )
    .await?;
    cdp.call("Debugger.enable", json!({})).await?;
    // Learn when the app exits (or crashes) while our session keeps it alive.
    if cdp
        .call(
            "NodeRuntime.notifyWhenWaitingForDisconnect",
            json!({ "enabled": true }),
        )
        .await
        .is_err()
    {
        cdp.call("Runtime.enable", json!({})).await?;
    }
    cdp.call("Runtime.runIfWaitingForDebugger", json!({}))
        .await?;
    Ok(())
}

async fn script_source(
    cdp: &Cdp,
    sources: &mut HashMap<String, String>,
    script_id: &str,
) -> Result<String> {
    if let Some(s) = sources.get(script_id) {
        return Ok(s.clone());
    }
    let v = cdp
        .call("Debugger.getScriptSource", json!({ "scriptId": script_id }))
        .await?;
    let src = v["scriptSource"].as_str().unwrap_or_default().to_string();
    sources.insert(script_id.to_string(), src.clone());
    Ok(src)
}

/// Read (and zero) precise coverage. `locate` turns a script URL into the
/// local file it reports for, or `None` for scripts that are not measured.
pub(crate) async fn take_scripts(
    cdp: &Cdp,
    sources: &mut HashMap<String, String>,
    locate: &(dyn Fn(&str) -> Option<PathBuf> + Sync),
) -> Result<Vec<V8Script>> {
    let v = cdp.call("Profiler.takePreciseCoverage", json!({})).await?;
    let list: Vec<ScriptCoverage> = serde_json::from_value(v["result"].clone())
        .map_err(|e| CollectError::Protocol(format!("unexpected coverage payload: {e}")))?;
    let mut scripts = Vec::new();
    for mut sc in list {
        if sc.url.is_empty() {
            // Coverage entries can omit the URL; scriptParsed always has it.
            sc.url = cdp
                .scripts
                .lock()
                .ok()
                .and_then(|s| s.get(&sc.script_id).map(|i| i.url.clone()))
                .unwrap_or_default();
        }
        let Some(path) = locate(&sc.url) else {
            continue;
        };
        let source = script_source(cdp, sources, &sc.script_id).await?;
        let source_map_url = cdp
            .scripts
            .lock()
            .ok()
            .and_then(|s| s.get(&sc.script_id).and_then(|i| i.source_map_url.clone()));
        scripts.push(V8Script {
            url: sc.url,
            path: Some(path),
            source,
            source_map_url,
            functions: sc.functions,
        });
    }
    Ok(scripts)
}

/// True when `path` is a script of the app rather than a dependency.
pub(crate) fn outside_node_modules(path: &Path) -> bool {
    !key(path).contains("/node_modules/")
}

#[async_trait]
impl Collector for NodeCollector {
    async fn start(&mut self, ctx: &StackCtx) -> Result<()> {
        self.root = ctx.root.clone();
        self.sources.clear();
        let inspect_port = free_port()?;
        let mut env = ctx.env.clone();
        env.push(("PORT".into(), ctx.app_port.to_string()));
        env.push(("RD_WORKER".into(), ctx.worker.to_string()));
        let proc = match &self.launch {
            Launch::Entry(entry) => {
                let node =
                    which::which("node").map_err(|_| CollectError::ToolMissing("node".into()))?;
                let args = vec![
                    format!("--inspect-brk=127.0.0.1:{inspect_port}"),
                    entry.display().to_string(),
                ];
                Proc::spawn(
                    Program::Exec {
                        program: &node,
                        args: &args,
                    },
                    &ctx.cwd,
                    &env,
                    &ctx.log_path,
                )?
            }
            Launch::Start(cmd) => {
                let boot = ctx.agents_dir.join("node").join("boot.cjs");
                // The backend's own NODE_OPTIONS (config `env`, else ours) keeps
                // its loaders; the bootloader is added to it.
                let existing = env
                    .iter()
                    .rev()
                    .find(|(k, _)| k == "NODE_OPTIONS")
                    .map(|(_, v)| v.clone())
                    .or_else(|| std::env::var("NODE_OPTIONS").ok())
                    .unwrap_or_default();
                env.retain(|(k, _)| k != "NODE_OPTIONS");
                env.push((
                    "NODE_OPTIONS".into(),
                    format!("{existing} {}", node_options_require(&boot))
                        .trim()
                        .to_string(),
                ));
                env.push(("RELICDIG_INSPECT_PORT".into(), inspect_port.to_string()));
                // The V8 inspector runs any code it is sent: on this machine it
                // listens on loopback only, whatever the environment says.
                env.retain(|(k, _)| k != "RELICDIG_INSPECT_HOST");
                env.push(("RELICDIG_INSPECT_HOST".into(), "127.0.0.1".into()));
                env.push((
                    "RELICDIG_BACKEND_ROOT".into(),
                    ctx.root.display().to_string(),
                ));
                env.push(("RELICDIG_BACKEND_DIR".into(), ctx.cwd.display().to_string()));
                Proc::spawn(Program::Shell(cmd), &ctx.cwd, &env, &ctx.log_path)?
            }
        };
        tracing::info!(backend = %ctx.name, pid = ?proc.id(), inspect_port, app_port = ctx.app_port, "backend started");
        self.proc = Some(proc);

        let ws = self.wait_for_inspector(inspect_port, ctx).await?;
        let cdp = Cdp::connect(&ws).await?;
        switch_on(&cdp).await?;
        self.cdp = Some(cdp);

        self.wait_for_app(ctx).await?;
        // Drop the start-up counters.
        self.cdp()?
            .call("Profiler.takePreciseCoverage", json!({}))
            .await?;
        Ok(())
    }

    async fn reset(&mut self) -> Result<()> {
        self.cdp()?
            .call("Profiler.takePreciseCoverage", json!({}))
            .await?;
        Ok(())
    }

    async fn snapshot(&mut self) -> Result<RawBackendCoverage> {
        let cdp = self.cdp.as_ref().ok_or(CollectError::NotRunning)?;
        let root = &self.root;
        let locate =
            |url: &str| url_to_path(url).filter(|p| is_under(p, root) && outside_node_modules(p));
        let scripts = take_scripts(cdp, &mut self.sources, &locate).await?;
        Ok(RawBackendCoverage::V8 { scripts })
    }

    fn healthy(&mut self) -> bool {
        let alive = self.proc.as_mut().is_some_and(|p| p.exited().is_none());
        alive
            && self
                .cdp
                .as_ref()
                .is_some_and(|c| !c.is_closed() && !c.is_exiting())
    }

    async fn stop(&mut self) -> Result<()> {
        if let Some(cdp) = self.cdp.take() {
            cdp.close();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if let Some(mut p) = self.proc.take() {
            p.kill().await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_options_paths_survive_node_s_escaping() {
        assert_eq!(
            node_options_require(Path::new(r"C:\Users\a b\boot.cjs")),
            r#"--require "C:/Users/a b/boot.cjs""#
        );
        assert_eq!(
            node_options_require(Path::new("/tmp/x/boot.cjs")),
            r#"--require "/tmp/x/boot.cjs""#
        );
    }

    #[test]
    fn file_urls_become_paths() {
        #[cfg(windows)]
        {
            assert_eq!(
                url_to_path("file:///C:/app/src/server.js"),
                Some(PathBuf::from(r"C:\app\src\server.js"))
            );
            assert!(is_under(
                Path::new(r"c:\App\src\server.js"),
                Path::new(r"C:\app\src")
            ));
        }
        #[cfg(unix)]
        {
            assert_eq!(
                url_to_path("file:///app/src/server.js"),
                Some(PathBuf::from("/app/src/server.js"))
            );
            assert!(is_under(Path::new("/app/src/x.js"), Path::new("/app/src/")));
        }
        assert_eq!(url_to_path("node:internal/main"), None);
        assert!(!is_under(
            Path::new("/app/srcx/a.js"),
            Path::new("/app/src")
        ));
    }
}
