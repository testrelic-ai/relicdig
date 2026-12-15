// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Python collector: coverage.py inside the backend, through the MIT agent in
//! `agents/python` (docs/decisions/0012).
//!
//! The agent folder goes first on `PYTHONPATH`, so the backend's Python runs
//! its `sitecustomize.py` at start-up. That starts coverage.py on the backend
//! root and, in the process that imports the app's code, a control API on
//! `127.0.0.1:<agent port>` that needs RelicDig's random token:
//! `POST /reset`, `GET /snapshot` and `GET /health`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::node::is_under;
use crate::proc::{Proc, Program};
use crate::{
    CollectError, Collector, LineHits, RawBackendCoverage, Result, StackCtx, free_port, log_tail,
};

/// Exit code of a backend whose Python has no usable coverage.py.
pub const EXIT_NEEDS_COVERAGE: &str = "86";
/// Start of the agent's one-line error about coverage.py.
const NEEDS_COVERAGE: &str = "RelicDig agent: coverage>=7.4 is required";

const AGENT_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
struct FileLines {
    executed: Vec<u32>,
    executable: Vec<u32>,
}

pub struct PythonCollector {
    start: String,
    proc: Option<Proc>,
    agent_port: u16,
    token: String,
    root: PathBuf,
}

impl std::fmt::Debug for PythonCollector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PythonCollector")
            .field("start", &self.start)
            .finish()
    }
}

/// `PYTHONPATH` with `dir` in front of what is already there.
pub fn python_path(dir: &Path, existing: Option<&str>) -> String {
    let sep = if cfg!(windows) { ";" } else { ":" };
    match existing.filter(|e| !e.is_empty()) {
        Some(e) => format!("{}{sep}{e}", dir.display()),
        None => dir.display().to_string(),
    }
}

/// The error for a backend that ended before it was ready.
pub(crate) fn early_exit(status: String, tail: String) -> CollectError {
    if status == EXIT_NEEDS_COVERAGE || tail.contains(NEEDS_COVERAGE) {
        let line = tail
            .lines()
            .find(|l| l.contains(NEEDS_COVERAGE))
            .map(|l| l.trim().trim_start_matches("RelicDig agent: ").to_string())
            .unwrap_or_else(|| {
                "coverage>=7.4 is required in the backend's Python environment".into()
            });
        return CollectError::Requirement(line);
    }
    CollectError::EarlyExit { status, tail }
}

/// Windows paths from `canonicalize` start with `\\?\`; coverage.py's don't.
fn plain(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => p,
    }
}

/// A path the agent reported, rewritten onto `root` when coverage.py saw it
/// through a symbolic link (it reports real paths).
fn under_root(path: &Path, root: &Path, real_root: Option<&Path>) -> Option<PathBuf> {
    if is_under(path, root) {
        return Some(path.to_path_buf());
    }
    let real = real_root?;
    let rel = path.strip_prefix(real).ok()?;
    Some(root.join(rel))
}

/// Parse the agent's `/snapshot` answer into files under `root`.
pub fn files_from_snapshot(body: &str, root: &Path) -> Result<Vec<LineHits>> {
    let real_root = std::fs::canonicalize(root).ok().map(plain);
    lines_from_snapshot(body, &|path| {
        under_root(Path::new(path), root, real_root.as_deref())
    })
}

/// Parse the agent's `/snapshot` answer; `locate` turns each reported path
/// into the local file it stands for, or `None` to leave it out.
pub fn lines_from_snapshot(
    body: &str,
    locate: &dyn Fn(&str) -> Option<PathBuf>,
) -> Result<Vec<LineHits>> {
    let map: BTreeMap<String, FileLines> = serde_json::from_str(body)
        .map_err(|e| CollectError::Protocol(format!("unexpected agent snapshot: {e}")))?;
    let mut files = Vec::new();
    for (path, lines) in map {
        let Some(path) = locate(&path) else {
            continue;
        };
        files.push(LineHits {
            path,
            executed: lines.executed,
            executable: lines.executable,
        });
    }
    Ok(files)
}

/// One request to the agent on `127.0.0.1:<port>`: `(status, body)`.
pub(crate) async fn agent_call(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
) -> std::io::Result<(u16, String)> {
    let work = async {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await?;
        s.write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nx-relicdig-token: {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await?;
        // The agent answers HTTP/1.0 and closes the connection.
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await?;
        let text = String::from_utf8_lossy(&buf);
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head
            .split_ascii_whitespace()
            .nth(1)
            .and_then(|c| c.parse::<u16>().ok())
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "not an HTTP answer")
            })?;
        Ok((status, body.to_string()))
    };
    tokio::time::timeout(AGENT_TIMEOUT, work)
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "no answer"))?
}

/// A request to the agent that must answer 200.
pub(crate) async fn agent_ask(port: u16, token: &str, method: &str, path: &str) -> Result<String> {
    match agent_call(port, token, method, path).await {
        Ok((200, body)) => Ok(body),
        Ok((status, body)) => Err(CollectError::Protocol(format!(
            "agent: {method} {path} answered {status}: {}",
            body.trim()
        ))),
        Err(e) => Err(CollectError::Protocol(format!(
            "agent: {method} {path}: {e}"
        ))),
    }
}

impl PythonCollector {
    /// `start` is the backend's start command, already templated.
    pub fn new(start: String) -> PythonCollector {
        PythonCollector {
            start,
            proc: None,
            agent_port: 0,
            token: String::new(),
            root: PathBuf::new(),
        }
    }

    /// The agent's port on 127.0.0.1 (0 before `start`).
    pub fn agent_port(&self) -> u16 {
        self.agent_port
    }

    /// One request to the agent: `(status, body)`.
    async fn call(&self, method: &str, path: &str) -> std::io::Result<(u16, String)> {
        agent_call(self.agent_port, &self.token, method, path).await
    }

    /// A request that must answer 200.
    async fn ask(&self, method: &str, path: &str) -> Result<String> {
        agent_ask(self.agent_port, &self.token, method, path).await
    }

    async fn wait_until_ready(&mut self, ctx: &StackCtx) -> Result<()> {
        let started = Instant::now();
        let mut agent = false;
        loop {
            if let Some(status) = self.proc.as_mut().and_then(Proc::exited) {
                return Err(early_exit(status, log_tail(&ctx.log_path, 50)));
            }
            if !agent {
                if let Ok((200, body)) = self.call("GET", "/health").await {
                    tracing::info!(backend = %ctx.name, health = %body.trim(), "python agent ready");
                    agent = true;
                }
            }
            if agent
                && TcpStream::connect(("127.0.0.1", ctx.app_port))
                    .await
                    .is_ok()
            {
                return Ok(());
            }
            if started.elapsed() > ctx.ready_timeout {
                let what = if agent {
                    format!(
                        "nothing listens on 127.0.0.1:{} (does the start command pass ${{PORT}} to the server?)",
                        ctx.app_port
                    )
                } else {
                    format!(
                        "RelicDig's Python agent did not answer on 127.0.0.1:{}. It starts in the process that imports code from {}: check that the start command runs Python without -I or -E (which ignore PYTHONPATH) and that `root` holds the app's modules",
                        self.agent_port,
                        ctx.root.display()
                    )
                };
                return Err(CollectError::Timeout {
                    secs: ctx.ready_timeout.as_secs(),
                    what,
                    tail: log_tail(&ctx.log_path, 50),
                });
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

#[async_trait]
impl Collector for PythonCollector {
    async fn start(&mut self, ctx: &StackCtx) -> Result<()> {
        self.root = ctx.root.clone();
        self.agent_port = free_port()?;
        self.token = uuid::Uuid::new_v4().simple().to_string();
        let agent_dir = ctx.agents_dir.join("python");
        let existing = ctx
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == "PYTHONPATH")
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var("PYTHONPATH").ok());
        let mut env = ctx.env.clone();
        env.push(("PORT".into(), ctx.app_port.to_string()));
        env.push(("RD_WORKER".into(), ctx.worker.to_string()));
        env.push((
            "PYTHONPATH".into(),
            python_path(&agent_dir, existing.as_deref()),
        ));
        env.push(("RELICDIG_AGENT_PORT".into(), self.agent_port.to_string()));
        // On this machine the agent listens on loopback only, whatever the
        // environment says (Docker stacks set their own host).
        env.retain(|(k, _)| k != "RELICDIG_AGENT_HOST");
        env.push(("RELICDIG_AGENT_HOST".into(), "127.0.0.1".into()));
        env.push(("RELICDIG_SOURCE".into(), ctx.root.display().to_string()));
        env.push(("RELICDIG_TOKEN".into(), self.token.clone()));
        // Without this, Python buffers the app's output and a crash loses the log tail.
        if !ctx.env.iter().any(|(k, _)| k == "PYTHONUNBUFFERED")
            && std::env::var_os("PYTHONUNBUFFERED").is_none()
        {
            env.push(("PYTHONUNBUFFERED".into(), "1".into()));
        }
        let proc = Proc::spawn(Program::Shell(&self.start), &ctx.cwd, &env, &ctx.log_path)?;
        tracing::info!(backend = %ctx.name, pid = ?proc.id(), agent_port = self.agent_port, app_port = ctx.app_port, "python backend started");
        self.proc = Some(proc);
        self.wait_until_ready(ctx).await?;
        // Drop the start-up coverage: imports and module-level code.
        self.reset().await
    }

    async fn reset(&mut self) -> Result<()> {
        self.ask("POST", "/reset").await.map(|_| ())
    }

    async fn snapshot(&mut self) -> Result<RawBackendCoverage> {
        let body = self.ask("GET", "/snapshot").await?;
        Ok(RawBackendCoverage::Lines {
            files: files_from_snapshot(&body, &self.root)?,
        })
    }

    fn healthy(&mut self) -> bool {
        self.proc.as_mut().is_some_and(|p| p.exited().is_none())
    }

    async fn stop(&mut self) -> Result<()> {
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
    fn agent_folder_goes_first_on_pythonpath() {
        let dir = Path::new("agents").join("python");
        assert_eq!(python_path(&dir, None), dir.display().to_string());
        assert_eq!(python_path(&dir, Some("")), dir.display().to_string());
        let sep = if cfg!(windows) { ";" } else { ":" };
        assert_eq!(
            python_path(&dir, Some("lib")),
            format!("{}{sep}lib", dir.display())
        );
    }

    #[test]
    fn missing_coverage_is_a_requirement() {
        let tail = "INFO: something\nRelicDig agent: coverage>=7.4 is required in the backend's Python environment (/usr/bin/python3), found none; install it with: /usr/bin/python3 -m pip install \"coverage>=7.4\"";
        match early_exit("1".into(), tail.into()) {
            CollectError::Requirement(m) => {
                assert!(m.starts_with("coverage>=7.4 is required"), "{m}");
                assert!(m.contains("pip install"), "{m}");
            }
            e => panic!("{e:?}"),
        }
        assert!(matches!(
            early_exit(EXIT_NEEDS_COVERAGE.into(), String::new()),
            CollectError::Requirement(_)
        ));
        assert!(matches!(
            early_exit("1".into(), "Traceback ...".into()),
            CollectError::EarlyExit { .. }
        ));
    }

    #[test]
    fn snapshot_keeps_files_under_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("app");
        std::fs::create_dir_all(&root).unwrap();
        let inside = root.join("main.py");
        let outside = dir.path().join("other.py");
        let body = serde_json::json!({
            inside.display().to_string(): { "executed": [3, 4], "executable": [1, 3, 4, 5] },
            outside.display().to_string(): { "executed": [1], "executable": [1] },
        })
        .to_string();
        let files = files_from_snapshot(&body, &root).unwrap();
        assert_eq!(
            files,
            vec![LineHits {
                path: inside,
                executed: vec![3, 4],
                executable: vec![1, 3, 4, 5],
            }]
        );
        assert!(files_from_snapshot("[]", &root).is_err());
    }
}
