// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Node collector: V8 precise coverage over the inspector protocol.
//!
//! Coverage is switched on *before* user code runs (`--inspect-brk`, then
//! `Profiler.startPreciseCoverage`, then `Runtime.runIfWaitingForDebugger`),
//! otherwise lazily compiled functions get no counters. The start-up counters
//! are discarded once the app port accepts connections.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::cdp::{Cdp, http_get_local};
use crate::maps::{MapCache, Paths, ScannedSet, foreign_script};
use crate::proc::{Proc, Program};
use crate::{
    CollectError, Collector, RawBackendCoverage, Result, ScriptStats, StackCtx, V8Function,
    V8Script, free_port, log_tail,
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
    scripts: Scripts,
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

pub(crate) fn key(p: &Path) -> String {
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
            scripts: Scripts::default(),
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

/// What a Node collector keeps about the scripts of its process: their
/// sources, the maps of bundled scripts, and counts for the run's warnings.
#[derive(Default)]
pub(crate) struct Scripts {
    /// Script ID -> source, fetched once.
    sources: HashMap<String, String>,
    maps: MapCache,
    files: Arc<ScannedSet>,
    seen: HashSet<String>,
    kept: HashSet<String>,
    next_unmapped: HashSet<String>,
    /// Counts of earlier processes (the backend restarted).
    before: ScriptStats,
}

impl Scripts {
    /// A new process: script IDs start over, map files stay cached.
    pub(crate) fn restart(&mut self, files: Arc<ScannedSet>) {
        self.before = self.stats();
        self.sources.clear();
        self.maps.forget_scripts();
        self.seen.clear();
        self.kept.clear();
        self.next_unmapped.clear();
        self.files = files;
    }

    pub(crate) fn stats(&self) -> ScriptStats {
        let mut s = self.before;
        s += ScriptStats {
            seen: self.seen.len() as u64,
            kept: self.kept.len() as u64,
            next_server_unmapped: self.next_unmapped.len() as u64,
        };
        s
    }

    async fn source(&mut self, cdp: &Cdp, script_id: &str) -> Result<String> {
        if let Some(s) = self.sources.get(script_id) {
            return Ok(s.clone());
        }
        let v = cdp
            .call("Debugger.getScriptSource", json!({ "scriptId": script_id }))
            .await?;
        let src = v["scriptSource"].as_str().unwrap_or_default().to_string();
        self.sources.insert(script_id.to_string(), src.clone());
        Ok(src)
    }
}

/// True for a script of a Next.js server build (`.next/server`, or
/// `.next/dev/server` in `next dev`).
fn next_server_script(url: &str) -> bool {
    let u = url.replace('\\', "/");
    u.contains("/.next/server/") || u.contains("/.next/dev/server/")
}

/// Whether a script's coverage is read (and its source fetched): a scanned
/// file, or a bundle whose map names one. A script under the root that is
/// neither (a `.next` chunk of libraries with `root: .`) is not; without
/// the scanned files (not known), every script under the root is.
fn keep(own: bool, scanned: bool, mapped: bool, files_known: bool) -> bool {
    scanned || mapped || (own && !files_known)
}

/// Read (and zero) precise coverage. A script is kept when `locate` turns
/// its URL into the local file it reports for and that file is scanned, or
/// when its source map names a scanned file of the backend (a bundle). Both
/// are decided before the source is fetched. `paths` turns paths as the
/// process sees them into local ones.
pub(crate) async fn take_scripts(
    cdp: &Cdp,
    state: &mut Scripts,
    locate: &(dyn Fn(&str) -> Option<PathBuf> + Sync),
    paths: &Paths<'_>,
) -> Result<Vec<V8Script>> {
    let v = cdp.call("Profiler.takePreciseCoverage", json!({})).await?;
    let list: Vec<ScriptCoverage> = serde_json::from_value(v["result"].clone())
        .map_err(|e| CollectError::Protocol(format!("unexpected coverage payload: {e}")))?;
    let mut scripts = Vec::new();
    let live: HashSet<String> = list.iter().map(|sc| sc.script_id.clone()).collect();
    for mut sc in list {
        let info = cdp
            .scripts
            .lock()
            .ok()
            .and_then(|s| s.get(&sc.script_id).cloned());
        if sc.url.is_empty() {
            // Coverage entries can omit the URL; scriptParsed always has it.
            sc.url = info.as_ref().map(|i| i.url.clone()).unwrap_or_default();
        }
        let source_map_url = info.and_then(|i| i.source_map_url);
        if state.seen.insert(sc.script_id.clone())
            && source_map_url.is_none()
            && next_server_script(&sc.url)
        {
            state.next_unmapped.insert(sc.script_id.clone());
        }
        let own = locate(&sc.url);
        let scanned = own.as_deref().is_some_and(|p| state.files.contains(p));
        let files_known = !state.files.is_empty();
        let map = match &source_map_url {
            Some(m) if !scanned && !foreign_script(&sc.url) && files_known => {
                let files = state.files.clone();
                state
                    .maps
                    .script_map(&sc.script_id, &sc.url, m, &files, paths)
                    .await
            }
            _ => None,
        };
        if !keep(own.is_some(), scanned, map.is_some(), files_known) {
            continue;
        }
        if scanned || map.is_some() {
            state.kept.insert(sc.script_id.clone());
        }
        let source = state.source(cdp, &sc.script_id).await?;
        scripts.push(V8Script {
            path: own.or_else(|| (paths.script)(&sc.url)),
            url: sc.url,
            source,
            source_map_url,
            functions: sc.functions,
            map_origin: map.as_ref().map(|m| m.origin.clone()),
            map,
        });
    }
    // Scripts V8 no longer reports were collected: drop what is held for
    // them, so a long session (new scripts on every edit) does not grow.
    state.maps.retain_scripts(&live);
    state.sources.retain(|id, _| live.contains(id));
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
        self.scripts.restart(ctx.files.clone());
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
                env.retain(|(k, _)| k != "RELICDIG_NODE_PROCESS");
                if let Some(glob) = &ctx.process {
                    env.push(("RELICDIG_NODE_PROCESS".into(), glob.clone()));
                }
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
        let scripts = take_scripts(cdp, &mut self.scripts, &locate, &Paths::local()).await?;
        Ok(RawBackendCoverage::V8 { scripts })
    }

    fn script_stats(&self) -> ScriptStats {
        self.scripts.stats()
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

    /// An inspector that reports `scripts` (ID, URL, sourceMapURL) in
    /// coverage and records which sources are fetched.
    async fn fake_inspector(
        scripts: Vec<(&'static str, String, Option<String>)>,
    ) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let fetched = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = fetched.clone();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            for (id, url, map) in &scripts {
                let ev = json!({ "method": "Debugger.scriptParsed",
                    "params": { "scriptId": id, "url": url, "sourceMapURL": map.clone().unwrap_or_default() } });
                ws.send(Message::Text(ev.to_string().into())).await.unwrap();
            }
            while let Some(Ok(Message::Text(t))) = ws.next().await {
                let v: Value = serde_json::from_str(&t).unwrap();
                let result = match v["method"].as_str() {
                    Some("Profiler.takePreciseCoverage") => {
                        let list: Vec<Value> = scripts
                            .iter()
                            .map(|(id, _, _)| json!({ "scriptId": id, "url": "", "functions": [] }))
                            .collect();
                        json!({ "result": list })
                    }
                    Some("Debugger.getScriptSource") => {
                        let id = v["params"]["scriptId"].as_str().unwrap().to_string();
                        log.lock().unwrap().push(id.clone());
                        json!({ "scriptSource": format!("// script {id}\n") })
                    }
                    _ => json!({}),
                };
                let reply = json!({ "id": v["id"], "result": result });
                ws.send(Message::Text(reply.to_string().into()))
                    .await
                    .unwrap();
            }
        });
        (url, fetched)
    }

    /// With `root: .`, `.next` chunks are under the root: only those whose
    /// map names a scanned file are read, and that is decided before any
    /// source is fetched. A scanned file is read as before.
    #[tokio::test]
    async fn bundles_are_kept_by_their_map_before_their_source_is_fetched() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let root = PathBuf::from(root.to_string_lossy().trim_start_matches(r"\\?\"));
        let chunks = root.join(".next/server/chunks");
        std::fs::create_dir_all(&chunks).unwrap();
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::write(root.join("app/route.ts"), "export function POST() {}\n").unwrap();
        std::fs::write(root.join("server.js"), "require('./x');\n").unwrap();
        let map = |src: &str| {
            json!({ "version": 3, "sources": [src], "names": [], "mappings": "AAAA" }).to_string()
        };
        std::fs::write(chunks.join("app.js"), "x\n").unwrap();
        std::fs::write(chunks.join("app.js.map"), map("../../../app/route.ts")).unwrap();
        std::fs::write(chunks.join("lib.js"), "x\n").unwrap();
        std::fs::write(
            chunks.join("lib.js.map"),
            map("../../../node_modules/react/index.js"),
        )
        .unwrap();
        let url = |p: &Path| url::Url::from_file_path(p).unwrap().to_string();
        let scripts = vec![
            ("1", url(&root.join("server.js")), None),
            (
                "2",
                url(&chunks.join("app.js")),
                Some("app.js.map".to_string()),
            ),
            (
                "3",
                url(&chunks.join("lib.js")),
                Some("lib.js.map".to_string()),
            ),
            ("4", url(&chunks.join("plain.js")), None),
            (
                "5",
                url(&root.join("node_modules/next/dist/server/next.js")),
                Some("next.js.map".to_string()),
            ),
        ];
        let locate =
            |u: &str| url_to_path(u).filter(|p| is_under(p, &root) && outside_node_modules(p));
        for (files, want_kept, want_fetched) in [
            // server.js and route.ts are scanned: server.js as itself, the
            // app chunk through its map. The library chunk is never fetched.
            (
                vec![root.join("server.js"), root.join("app/route.ts")],
                vec!["1", "2"],
                vec!["1", "2"],
            ),
            // No scanned set (not known): every script under the root, as
            // before maps were read.
            (vec![], vec!["1", "2", "3", "4"], vec!["1", "2", "3", "4"]),
        ] {
            let (ws, fetched) = fake_inspector(scripts.clone()).await;
            let cdp = Cdp::connect(&ws).await.unwrap();
            let mut state = Scripts::default();
            state.restart(Arc::new(ScannedSet::new(files.clone(), &root, &root)));
            let got = take_scripts(&cdp, &mut state, &locate, &Paths::local())
                .await
                .unwrap();
            let ids: Vec<&str> = got
                .iter()
                .map(|s| {
                    scripts
                        .iter()
                        .find(|(_, u, _)| *u == s.url)
                        .map(|(id, _, _)| *id)
                        .unwrap()
                })
                .collect();
            assert_eq!(ids, want_kept, "{files:?}");
            assert_eq!(*fetched.lock().unwrap(), want_fetched, "{files:?}");
            if !files.is_empty() {
                assert!(got[1].map.is_some() && got[0].map.is_none());
                // One map file held for the app chunk, one for the library
                // chunk (naming nothing scanned), and both scripts' entries.
                assert_eq!(state.maps.held(), (2, 2));
            }
        }
    }

    /// The bootloader's process choice, run in Node with made-up processes.
    #[test]
    fn boot_picks_the_process_that_runs_the_app() {
        let Ok(node) = which::which("node") else {
            eprintln!("node is not on PATH; skipped");
            return;
        };
        let boot = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../agents/node/boot.cjs");
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("decide.cjs");
        std::fs::write(
            &script,
            format!(
                "const path = require('node:path');\nconst {{ decide }} = require({:?});\nconst cases = require(process.argv[2]);\nconsole.log(JSON.stringify(cases.map((c) => decide({{ ...c, main: path.resolve(c.main), real: c.real || c.main }}).attach)));\n",
                boot.display().to_string()
            ),
        )
        .unwrap();
        let w = r"C:\Program Files\nodejs\node_modules\npm\bin\npx-cli.js";
        let cases = serde_json::json!([
            // 0-1: `next dev`: the parent only forks; the child runs the app.
            { "main": "/p/node_modules/next/dist/bin/next", "args": ["dev", "--port", "3000"], "env": {}, "root": "/p", "dir": "/p", "platform": "linux" },
            { "main": "/p/node_modules/next/dist/server/lib/start-server.js", "args": [], "env": { "NEXT_PRIVATE_WORKER": "1" }, "root": "/p/app", "dir": "/p", "platform": "linux" },
            // 2: start-server.js without the worker marker is not the dev child.
            { "main": "/p/node_modules/next/dist/server/lib/start-server.js", "args": [], "env": {}, "root": "/p", "dir": "/p", "platform": "linux" },
            // 3: `next start` runs in the CLI process, also through the .bin symlink.
            { "main": "/p/node_modules/.bin/next", "real": "/p/node_modules/next/dist/bin/next", "args": ["start"], "env": {}, "root": "/p/app", "dir": "/p", "platform": "linux" },
            // 4-7: build workers, tsc, telemetry and npx never, even under root.
            { "main": "/p/node_modules/next/dist/lib/worker/worker-process-child.js", "args": [], "env": {}, "root": "/p", "dir": "/p", "platform": "linux" },
            { "main": "/p/node_modules/typescript/lib/tsc.js", "args": ["--showConfig"], "env": {}, "root": "/p", "dir": "/p", "platform": "linux" },
            { "main": "/p/node_modules/next/dist/telemetry/detached-flush.js", "args": [], "env": {}, "root": "/p", "dir": "/p", "platform": "linux" },
            { "main": w, "args": ["next", "dev"], "env": {}, "root": "/p", "dir": "/p", "platform": "win32" },
            // 8-9: today's rules for everything else.
            { "main": "/p/src/server.js", "args": [], "env": {}, "root": "/p/src", "dir": "/p", "platform": "linux" },
            { "main": "/p/node_modules/tsx/dist/cli.mjs", "args": ["src/server.ts"], "env": {}, "root": "/p/src", "dir": "/p", "platform": "linux" },
            // 10-12: `process` replaces every rule.
            { "main": "/p/dist/server/main.js", "args": [], "env": { "RELICDIG_NODE_PROCESS": "**/server/main.js" }, "root": "/x", "dir": "/x", "platform": "linux" },
            { "main": "/p/src/server.js", "args": [], "env": { "RELICDIG_NODE_PROCESS": "**/server/main.js" }, "root": "/p/src", "dir": "/p", "platform": "linux" },
            { "main": "/p/node_modules/next/dist/server/lib/start-server.js", "args": [], "env": { "RELICDIG_NODE_PROCESS": "next/dist/server/lib/start-server.js" }, "root": "/x", "dir": "/x", "platform": "linux" },
            // 13: Windows paths compare without case.
            { "main": r"C:\P\Node_Modules\Next\dist\bin\next", "args": ["start"], "env": {}, "root": r"C:\P\app", "dir": r"C:\P", "platform": "win32" }
        ]);
        let cases_file = dir.path().join("cases.json");
        std::fs::write(&cases_file, cases.to_string()).unwrap();
        let out = std::process::Command::new(node)
            .arg(&script)
            .arg(&cases_file)
            .env_remove("RELICDIG_INSPECT_PORT")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let got: Vec<bool> = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            got,
            [
                false, true, false, true, false, false, false, false, true, false, true, false,
                true, true
            ]
        );
    }
}
