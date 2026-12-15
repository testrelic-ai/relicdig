// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Backend coverage collectors behind one trait.
//!
//! `node` measures V8 precise coverage over the inspector protocol; `dotnet`
//! reads block hits from a probe compiled into an instrumented build of the
//! app; `python` reads coverage.py's lines through an agent inside the app.
//! `docker` attaches the Node and Python collectors to Compose services
//! instead of starting a process. Go, JVM and Rust collectors plug in later
//! without touching the orchestrator.

mod cdp;
pub mod docker;
pub mod dotnet;
pub mod maps;
pub mod node;
pub mod proc;
pub mod python;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

pub use dotnet::{BlockHits, DotnetApp, DotnetCollector};
pub use maps::{ScannedSet, ScriptMap};
pub use node::{Launch, NodeCollector};
pub use python::PythonCollector;

#[derive(thiserror::Error, Debug)]
pub enum CollectError {
    #[error("`{0}` was not found on PATH")]
    ToolMissing(String),
    /// Something the backend's own environment must provide is missing
    /// (coverage.py for Python backends).
    #[error("{0}")]
    Requirement(String),
    #[error("cannot start the backend: {0}")]
    Spawn(String),
    #[error("the backend exited before it was ready (exit {status}); last log lines:\n{tail}")]
    EarlyExit { status: String, tail: String },
    #[error("the backend did not become ready within {secs}s: {what}; last log lines:\n{tail}")]
    Timeout {
        secs: u64,
        what: String,
        tail: String,
    },
    #[error("inspector protocol error: {0}")]
    Protocol(String),
    #[error("the backend is not running")]
    NotRunning,
    /// A `docker compose` (or `podman compose`) command failed.
    #[error("{0}")]
    Docker(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, CollectError>;

/// Everything a collector needs to start one backend in one stack.
#[derive(Debug, Clone)]
pub struct StackCtx {
    pub name: String,
    pub worker: u32,
    /// Port the app listens on (`${PORT}`).
    pub app_port: u16,
    /// Working folder for the process (the backend's source folder).
    pub cwd: PathBuf,
    /// Backend root: only scripts under it are collected.
    pub root: PathBuf,
    /// Extra environment, already templated.
    pub env: Vec<(String, String)>,
    pub log_path: PathBuf,
    /// Folder the embedded agents were written to.
    pub agents_dir: PathBuf,
    pub ready_timeout: Duration,
    /// Node: a glob on the real path of the main script to measure
    /// (`backend[].process`); the bootloader's built-in rules when None.
    pub process: Option<String>,
    /// The backend's scanned files: a bundled script is kept when its source
    /// map names one of them.
    pub files: Arc<ScannedSet>,
}

/// One V8 coverage range. Offsets count UTF-16 code units.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct V8Range {
    pub start_offset: u32,
    pub end_offset: u32,
    pub count: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct V8Function {
    pub function_name: String,
    pub ranges: Vec<V8Range>,
    #[serde(default)]
    pub is_block_coverage: bool,
}

/// One script's precise coverage since the last reset.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct V8Script {
    pub url: String,
    /// Local path of the script, when it is a file.
    pub path: Option<PathBuf>,
    /// The script text V8 compiled (offsets refer to it).
    pub source: String,
    pub source_map_url: Option<String>,
    pub functions: Vec<V8Function>,
    /// The script's source map, when the script is a bundle (or an `eval`
    /// module) built from scanned files rather than one of them itself.
    #[serde(skip)]
    pub map: Option<Arc<ScriptMap>>,
    /// Where that map was read from (a file, or `inline`), for raw dumps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_origin: Option<String>,
}

/// Executed and executable lines of one file (Python).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct LineHits {
    pub path: PathBuf,
    pub executed: Vec<u32>,
    pub executable: Vec<u32>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum RawBackendCoverage {
    V8 {
        scripts: Vec<V8Script>,
    },
    Lines {
        files: Vec<LineHits>,
    },
    /// Block IDs per file (.NET).
    Blocks {
        files: Vec<BlockHits>,
    },
}

#[async_trait]
pub trait Collector: Send {
    /// Start the backend process with coverage on; return once it serves traffic.
    async fn start(&mut self, ctx: &StackCtx) -> Result<()>;
    /// Zero all counters (called just before each test).
    async fn reset(&mut self) -> Result<()>;
    /// Read counters since the last reset (Node's call also zeroes them; callers must not rely on either).
    async fn snapshot(&mut self) -> Result<RawBackendCoverage>;
    /// True while the process is alive (checked between tests).
    fn healthy(&mut self) -> bool;
    /// What the collector saw of the backend's scripts so far (Node).
    fn script_stats(&self) -> ScriptStats {
        ScriptStats::default()
    }
    async fn stop(&mut self) -> Result<()>;
}

/// Counts a Node collector keeps over the run, for the run's warnings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScriptStats {
    /// Scripts in coverage reads.
    pub seen: u64,
    /// Scripts kept: a scanned file, or a bundle whose map names one.
    pub kept: u64,
    /// Scripts under `.next/server` with no source map comment.
    pub next_server_unmapped: u64,
}

impl std::ops::AddAssign for ScriptStats {
    fn add_assign(&mut self, o: ScriptStats) {
        self.seen += o.seen;
        self.kept += o.kept;
        self.next_server_unmapped += o.next_server_unmapped;
    }
}

/// The last `n` lines of a log file.
pub fn log_tail(path: &std::path::Path, n: usize) -> String {
    let text = std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// A free TCP port on 127.0.0.1.
pub fn free_port() -> std::io::Result<u16> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    Ok(l.local_addr()?.port())
}
