// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The `docker compose` (or `podman compose`) command line for one project.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;

use super::attach::{ContainerState, Engine};
use super::model;
use crate::proc::{Proc, Program};
use crate::{CollectError, Result};

/// The container engine's command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cli {
    Docker,
    Podman,
}

impl Cli {
    pub fn program(self) -> &'static str {
        match self {
            Cli::Docker => "docker",
            Cli::Podman => "podman",
        }
    }
}

/// Timeouts for the short commands (`port`, `ps`, `inspect`).
const SHORT: Duration = Duration::from_secs(60);

/// `docker compose -p <project> -f <file>...` run from `cwd` with `env`.
#[derive(Debug, Clone)]
pub struct Compose {
    pub cli: Cli,
    /// The `docker` or `podman` executable.
    pub program: PathBuf,
    pub project: String,
    /// The user's files in order, then RelicDig's override.
    pub files: Vec<PathBuf>,
    pub cwd: PathBuf,
    /// Variables the override file refers to (the agent token).
    pub env: Vec<(String, String)>,
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

impl Compose {
    /// The engine's executable on PATH.
    pub fn locate(cli: Cli) -> Result<PathBuf> {
        which::which(cli.program()).map_err(|_| CollectError::ToolMissing(cli.program().into()))
    }

    /// `compose -p <project> -f ... <rest>`.
    pub fn args(&self, rest: &[&str]) -> Vec<String> {
        let mut a = vec!["compose".to_string(), "-p".into(), self.project.clone()];
        for f in &self.files {
            a.push("-f".into());
            a.push(f.display().to_string());
        }
        a.extend(rest.iter().map(|s| s.to_string()));
        a
    }

    /// The command line, for messages.
    pub fn display(&self, rest: &[&str]) -> String {
        let mut parts = vec![self.cli.program().to_string()];
        parts.extend(self.args(rest).into_iter().map(|a| {
            if a.contains(' ') {
                format!("\"{a}\"")
            } else {
                a
            }
        }));
        parts.join(" ")
    }

    fn std_command(&self, args: &[String]) -> std::process::Command {
        let mut c = std::process::Command::new(&self.program);
        c.args(args)
            .current_dir(&self.cwd)
            .envs(self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::null());
        c
    }

    async fn run_args(&self, args: Vec<String>, timeout: Duration) -> Result<Output> {
        let mut c = tokio::process::Command::from(self.std_command(&args));
        c.kill_on_drop(true);
        let what = format!("{} {}", self.cli.program(), args.join(" "));
        match tokio::time::timeout(timeout, c.output()).await {
            Ok(Ok(o)) => Ok(o),
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(CollectError::ToolMissing(self.cli.program().into()))
            }
            Ok(Err(e)) => Err(CollectError::Docker(format!("cannot run `{what}`: {e}"))),
            Err(_) => Err(CollectError::Docker(format!(
                "`{what}` did not finish within {}s",
                timeout.as_secs()
            ))),
        }
    }

    /// Run `compose ... <rest>` and return its output, whatever the exit code.
    pub async fn output(&self, rest: &[&str], timeout: Duration) -> Result<Output> {
        self.run_args(self.args(rest), timeout).await
    }

    /// Run `compose ... <rest>`; an error carries the command's stderr.
    pub async fn run(&self, rest: &[&str], timeout: Duration) -> Result<String> {
        let o = self.output(rest, timeout).await?;
        if o.status.success() {
            Ok(text(&o.stdout))
        } else {
            Err(CollectError::Docker(format!(
                "`{}` failed: {}",
                self.display(rest),
                text(&o.stderr).trim()
            )))
        }
    }

    /// Run the engine itself (`docker inspect ...`, `docker version ...`).
    pub async fn engine_output(&self, args: &[&str], timeout: Duration) -> Result<Output> {
        self.run_args(args.iter().map(|s| s.to_string()).collect(), timeout)
            .await
    }

    /// Start `compose ... <rest>` in the background, its output in `log`.
    pub fn spawn(&self, rest: &[&str], log: &Path) -> Result<Proc> {
        let args = self.args(rest);
        Proc::spawn(
            Program::Exec {
                program: &self.program,
                args: &args,
            },
            &self.cwd,
            &self.env,
            log,
        )
    }

    /// The host port `port` of `service` is published on.
    pub async fn port(&self, service: &str, port: u16) -> Result<Option<u16>> {
        let o = self
            .output(&["port", service, &port.to_string()], SHORT)
            .await?;
        if !o.status.success() {
            return Ok(None);
        }
        model::parse_published(&text(&o.stdout))
            .map_err(|e| CollectError::Docker(format!("port {port} of service `{service}`: {e}")))
    }

    /// The service's container ID (running or not).
    pub async fn container_id(&self, service: &str) -> Result<Option<String>> {
        let o = self.output(&["ps", "-a", "-q", service], SHORT).await?;
        Ok(text(&o.stdout)
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(String::from))
    }

    /// The state of a container.
    pub async fn inspect_state(&self, id: &str) -> Result<Option<ContainerState>> {
        let o = self
            .engine_output(&["inspect", "--format", "{{json .State}}", id], SHORT)
            .await?;
        Ok(o.status
            .success()
            .then(|| model::parse_state(&text(&o.stdout)))
            .flatten())
    }

    /// The service container's state, read without async (for `healthy()`).
    /// `Err` when the engine could not be asked.
    pub fn state_blocking(&self, service: &str) -> Result<Option<ContainerState>> {
        let ps = self
            .std_command(&self.args(&["ps", "-a", "-q", service]))
            .output()?;
        if !ps.status.success() {
            return Err(CollectError::Docker(format!(
                "`{}` failed: {}",
                self.display(&["ps", "-a", "-q", service]),
                text(&ps.stderr).trim()
            )));
        }
        let Some(id) = text(&ps.stdout)
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(String::from)
        else {
            return Ok(None);
        };
        let args: Vec<String> = ["inspect", "--format", "{{json .State}}", &id]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let o = self.std_command(&args).output()?;
        if !o.status.success() {
            return Ok(None);
        }
        Ok(model::parse_state(&text(&o.stdout)))
    }

    /// The last `tail` lines the service logged.
    pub async fn logs(&self, service: &str, tail: usize) -> String {
        let tail = tail.to_string();
        match self
            .output(
                &[
                    "logs",
                    "--no-color",
                    "--no-log-prefix",
                    "--tail",
                    &tail,
                    service,
                ],
                SHORT,
            )
            .await
        {
            Ok(o) => {
                let mut s = text(&o.stdout);
                s.push_str(&text(&o.stderr));
                s.trim_end().to_string()
            }
            Err(e) => format!("(no logs: {e})"),
        }
    }

    /// SHA-256 of files inside the service's container, as path -> hash.
    /// Tries `sha256sum`, then each fallback command (a script that prints
    /// the same lines, such as `node -e ...`). Files that are missing are
    /// left out of the answer.
    pub async fn hash_files(
        &self,
        service: &str,
        paths: &[String],
        fallbacks: &[&[&str]],
    ) -> Result<BTreeMap<String, String>> {
        let mut out = BTreeMap::new();
        // The agents must not start in these helper processes.
        let base = [
            "exec",
            "-T",
            "-e",
            "NODE_OPTIONS=",
            "-e",
            "RELICDIG_AGENT_PORT=",
            service,
        ];
        let mut tools: Vec<Vec<&str>> = vec![vec!["sha256sum"]];
        tools.extend(fallbacks.iter().map(|f| f.to_vec()));
        let mut tool = 0;
        for chunk in paths.chunks(100) {
            loop {
                let Some(t) = tools.get(tool) else {
                    return Err(CollectError::Docker(format!(
                        "cannot hash files inside service `{service}`: it has no `sha256sum`, and the fallbacks failed too"
                    )));
                };
                let mut args: Vec<&str> = base.to_vec();
                args.extend(t.iter());
                args.extend(chunk.iter().map(String::as_str));
                let o = self.output(&args, Duration::from_secs(120)).await?;
                let found = model::parse_hashes(&text(&o.stdout));
                let missing_tool = found.is_empty()
                    && !o.status.success()
                    && (matches!(o.status.code(), Some(126 | 127))
                        || text(&o.stderr).contains("not found"));
                if missing_tool {
                    tool += 1;
                    continue;
                }
                if found.is_empty() && !o.status.success() && chunk.len() == paths.len() {
                    // Nothing hashed at all: say why rather than report every file missing.
                    let err = text(&o.stderr);
                    if !err.contains("No such file") {
                        return Err(CollectError::Docker(format!(
                            "cannot hash files inside service `{service}`: {}",
                            err.trim()
                        )));
                    }
                }
                out.extend(found);
                break;
            }
        }
        Ok(out)
    }
}

/// A Compose project RelicDig started, as the collectors see it, plus the
/// `logs -f` processes that copy each service's output into the run folder.
#[derive(Debug)]
pub struct ComposeEngine {
    pub compose: Compose,
    logs: Mutex<HashMap<String, (PathBuf, Option<Proc>)>>,
}

impl ComposeEngine {
    pub fn new(compose: Compose) -> ComposeEngine {
        ComposeEngine {
            compose,
            logs: Mutex::new(HashMap::new()),
        }
    }

    /// Copy the service's logs into `log` (`since`: a timestamp, to skip what
    /// an earlier copy already wrote).
    pub fn follow_logs(&self, service: &str, log: &Path, since: Option<&str>) -> Result<()> {
        let mut rest = vec!["logs", "-f", "--no-color", "--no-log-prefix"];
        if let Some(s) = since {
            rest.push("--since");
            rest.push(s);
        }
        rest.push(service);
        let p = self.compose.spawn(&rest, log)?;
        if let Ok(mut l) = self.logs.lock() {
            l.insert(service.to_string(), (log.to_path_buf(), Some(p)));
        }
        Ok(())
    }

    /// Stop copying logs.
    pub async fn stop_logs(&self) {
        let procs: Vec<Proc> = self
            .logs
            .lock()
            .map(|mut l| l.values_mut().filter_map(|(_, p)| p.take()).collect())
            .unwrap_or_default();
        for mut p in procs {
            p.kill().await;
        }
    }

    fn take_log(&self, service: &str) -> Option<(PathBuf, Option<Proc>)> {
        self.logs
            .lock()
            .ok()
            .and_then(|mut l| l.get_mut(service).map(|(path, p)| (path.clone(), p.take())))
    }
}

/// Now, as Unix seconds (`logs --since` takes them like a timestamp).
fn now_unix() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        .to_string()
}

#[async_trait]
impl Engine for ComposeEngine {
    async fn published(&self, service: &str, port: u16) -> Result<Option<u16>> {
        self.compose.port(service, port).await
    }

    async fn state(&self, service: &str) -> Result<Option<ContainerState>> {
        match self.compose.container_id(service).await? {
            Some(id) => self.compose.inspect_state(&id).await,
            None => Ok(None),
        }
    }

    fn state_now(&self, service: &str) -> Result<Option<ContainerState>> {
        self.compose.state_blocking(service)
    }

    async fn restart(&self, service: &str) -> Result<()> {
        // A fresh `logs -f` follows the restarted container; the old one may not.
        let since = now_unix();
        let log = self.take_log(service);
        if let Some((_, Some(mut p))) = log {
            p.kill().await;
        }
        self.compose
            .run(
                &["restart", "--timeout", "2", service],
                Duration::from_secs(120),
            )
            .await?;
        if let Some((path, _)) = self.take_log(service) {
            let _ = self.follow_logs(service, &path, Some(&since));
        }
        Ok(())
    }

    async fn logs(&self, service: &str, tail: usize) -> String {
        self.compose.logs(service, tail).await
    }
}
