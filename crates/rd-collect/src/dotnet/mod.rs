// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! .NET collector: block hits from a probe compiled into an instrumented
//! build of the backend (docs/decisions/0010).
//!
//! [`build::build`] compiles the app once per run with a probe call at the
//! start of every block; [`DotnetCollector`] starts it with `dotnet <app>.dll`
//! and talks to the probe over a local TCP connection: `RESET` before each
//! test, `TAKE` after it.

pub mod build;
pub mod instrument;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

pub use build::{BuildInput, DotnetApp, ProbeFile, SourceFile};

use crate::proc::{Proc, Program};
use crate::{CollectError, Collector, RawBackendCoverage, Result, StackCtx, free_port, log_tail};

/// The blocks of one file that ran since the last reset.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct BlockHits {
    pub path: PathBuf,
    /// Block IDs.
    pub blocks: Vec<String>,
}

/// One connection to the probe; requests are answered in order.
struct ProbeConn {
    token: String,
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

impl ProbeConn {
    async fn connect(port: u16, token: &str) -> std::io::Result<ProbeConn> {
        let stream = TcpStream::connect(("127.0.0.1", port)).await?;
        stream.set_nodelay(true)?;
        let (r, w) = stream.into_split();
        Ok(ProbeConn {
            token: token.to_string(),
            reader: BufReader::new(r),
            writer: w,
        })
    }

    /// Send one command and collect its answer: one line, or for `TAKE` every
    /// line up to the closing `.`.
    async fn ask(&mut self, cmd: &str) -> Result<Vec<String>> {
        let work = async {
            self.writer
                .write_all(format!("{} {cmd}\n", self.token).as_bytes())
                .await?;
            let mut lines = Vec::new();
            loop {
                let mut line = String::new();
                if self.reader.read_line(&mut line).await? == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "the probe closed the connection",
                    ));
                }
                let line = line.trim_end().to_string();
                if cmd != "TAKE" {
                    lines.push(line);
                    return Ok(lines);
                }
                if line == "." {
                    return Ok(lines);
                }
                lines.push(line);
            }
        };
        match tokio::time::timeout(PROBE_TIMEOUT, work).await {
            Ok(Ok(lines)) => Ok(lines),
            Ok(Err(e)) => Err(CollectError::Protocol(format!("probe: {e}"))),
            Err(_) => Err(CollectError::Protocol(format!(
                "probe: no answer to {cmd} within {}s",
                PROBE_TIMEOUT.as_secs()
            ))),
        }
    }
}

/// `TAKE` lines (`<file> <block> <block> ...`) as block IDs per file. A block
/// that has no probe counts as run when its enclosing block ran.
pub fn hits_from_take(lines: &[String], files: &[ProbeFile]) -> Vec<BlockHits> {
    let mut ran: Vec<Vec<bool>> = files
        .iter()
        .map(|f| vec![false; f.block_ids.len()])
        .collect();
    for line in lines {
        let mut parts = line.split_ascii_whitespace();
        let Some(Ok(fi)) = parts.next().map(str::parse::<usize>) else {
            continue;
        };
        let Some(r) = ran.get_mut(fi) else { continue };
        for b in parts.filter_map(|b| b.parse::<usize>().ok()) {
            if let Some(slot) = r.get_mut(b) {
                *slot = true;
            }
        }
    }
    let mut out = Vec::new();
    for (f, r) in files.iter().zip(ran.iter_mut()) {
        // Parents come before their children, so one pass in order suffices.
        for b in 0..r.len() {
            if !f.probed[b] {
                r[b] = f.parents[b].is_some_and(|p| r[p]);
            }
        }
        let blocks: Vec<String> = f
            .block_ids
            .iter()
            .zip(r.iter())
            .filter(|(_, hit)| **hit)
            .map(|(id, _)| id.clone())
            .collect();
        if !blocks.is_empty() {
            out.push(BlockHits {
                path: f.path.clone(),
                blocks,
            });
        }
    }
    out
}

pub struct DotnetCollector {
    app: DotnetApp,
    proc: Option<Proc>,
    probe: Option<ProbeConn>,
    probe_port: u16,
    token: String,
}

impl std::fmt::Debug for DotnetCollector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DotnetCollector")
            .field("entry", &self.app.entry)
            .field("dll", &self.app.dll)
            .finish()
    }
}

impl DotnetCollector {
    pub fn new(app: DotnetApp) -> DotnetCollector {
        DotnetCollector {
            app,
            proc: None,
            probe: None,
            probe_port: 0,
            token: String::new(),
        }
    }

    /// The probe connection, opened on first use. `None` while no probe has
    /// started, which means no instrumented code has run yet.
    async fn probe(&mut self) -> Option<&mut ProbeConn> {
        if self.probe.is_none() {
            match ProbeConn::connect(self.probe_port, &self.token).await {
                Ok(c) => self.probe = Some(c),
                Err(e) => {
                    tracing::debug!(error = %e, "probe not reachable");
                    return None;
                }
            }
        }
        self.probe.as_mut()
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
            if TcpStream::connect(("127.0.0.1", ctx.app_port))
                .await
                .is_ok()
            {
                return Ok(());
            }
            if started.elapsed() > ctx.ready_timeout {
                return Err(CollectError::Timeout {
                    secs: ctx.ready_timeout.as_secs(),
                    what: format!(
                        "nothing listens on 127.0.0.1:{} (ASP.NET Core reads ASPNETCORE_URLS; other apps can read PORT)",
                        ctx.app_port
                    ),
                    tail: log_tail(&ctx.log_path, 50),
                });
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

fn has_env(env: &[(String, String)], key: &str) -> bool {
    env.iter().any(|(k, _)| k.eq_ignore_ascii_case(key))
}

#[async_trait]
impl Collector for DotnetCollector {
    async fn start(&mut self, ctx: &StackCtx) -> Result<()> {
        let dotnet =
            which::which("dotnet").map_err(|_| CollectError::ToolMissing("dotnet".into()))?;
        self.probe = None;
        self.probe_port = free_port()?;
        self.token = uuid_like();
        let mut env = build::dotnet_env();
        env.extend(ctx.env.iter().cloned());
        env.push(("PORT".into(), ctx.app_port.to_string()));
        if !has_env(&ctx.env, "ASPNETCORE_URLS") && !has_env(&ctx.env, "URLS") {
            env.push((
                "ASPNETCORE_URLS".into(),
                format!("http://127.0.0.1:{}", ctx.app_port),
            ));
        }
        env.push(("RD_WORKER".into(), ctx.worker.to_string()));
        env.push(("RELICDIG_PROBE_PORT".into(), self.probe_port.to_string()));
        env.push(("RELICDIG_PROBE_TOKEN".into(), self.token.clone()));
        let args = vec![self.app.dll.display().to_string()];
        let cwd = self
            .app
            .entry
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| ctx.cwd.clone());
        let proc = Proc::spawn(
            Program::Exec {
                program: &dotnet,
                args: &args,
            },
            &cwd,
            &env,
            &ctx.log_path,
        )?;
        tracing::info!(backend = %ctx.name, pid = ?proc.id(), probe_port = self.probe_port, app_port = ctx.app_port, "dotnet backend started");
        self.proc = Some(proc);
        self.wait_for_app(ctx).await?;
        // Drop the start-up counters.
        self.reset().await
    }

    async fn reset(&mut self) -> Result<()> {
        if let Some(p) = self.probe().await {
            p.ask("RESET").await?;
        }
        Ok(())
    }

    async fn snapshot(&mut self) -> Result<RawBackendCoverage> {
        let lines = match self.probe().await {
            Some(p) => p.ask("TAKE").await?,
            None => Vec::new(),
        };
        Ok(RawBackendCoverage::Blocks {
            files: hits_from_take(&lines, &self.app.files),
        })
    }

    fn healthy(&mut self) -> bool {
        self.proc.as_mut().is_some_and(|p| p.exited().is_none())
    }

    async fn stop(&mut self) -> Result<()> {
        self.probe = None;
        if let Some(mut p) = self.proc.take() {
            p.kill().await;
        }
        Ok(())
    }
}

/// A random token for the probe connection.
fn uuid_like() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_lines_become_block_ids() {
        let files = vec![
            ProbeFile {
                path: PathBuf::from("A.cs"),
                block_ids: vec!["a0".into(), "a1".into(), "a2".into()],
                parents: vec![None, Some(0), Some(0)],
                probed: vec![true, false, true],
            },
            ProbeFile {
                path: PathBuf::from("B.cs"),
                block_ids: vec!["b0".into()],
                parents: vec![None],
                probed: vec![true],
            },
        ];
        let lines = vec!["0 0".to_string(), "7 1".into(), "junk".into()];
        let hits = hits_from_take(&lines, &files);
        assert_eq!(
            hits,
            vec![BlockHits {
                path: PathBuf::from("A.cs"),
                // a1 has no probe and inherits from a0; a2 did not run.
                blocks: vec!["a0".into(), "a1".into()],
            }]
        );
        assert!(hits_from_take(&[], &files).is_empty());
    }

    #[test]
    fn tokens_differ() {
        assert_ne!(uuid_like(), uuid_like());
        assert_eq!(uuid_like().len(), 32);
    }
}
