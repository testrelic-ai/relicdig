// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! One isolated stack per worker: the backends under their collectors and a
//! gateway in front of the frontend.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use rs_collect::{CollectError, Collector, Launch, NodeCollector, RawBackendCoverage, StackCtx};
use rs_config::{FrontendMode, Runtime};
use rs_gateway::{BackendRoute, Gateway, GatewayConfig, ServeConfig};

use crate::exit::{Code, fail, not_yet};
use crate::project::Project;

pub struct BackendInstance {
    pub name: String,
    pub collector: Box<dyn Collector>,
    pub ctx: StackCtx,
    pub crashes: u32,
}

pub struct Stack {
    pub worker: u32,
    pub gateway: Gateway,
    pub backends: Vec<BackendInstance>,
}

/// Refuse features that later milestones deliver, before anything starts.
pub fn check_supported(project: &Project) -> Result<()> {
    let cfg = &project.cfg;
    if cfg.docker.is_some()
        || cfg.backends.iter().any(|b| b.docker.is_some())
        || cfg.frontend.as_ref().is_some_and(|f| f.docker.is_some())
    {
        return Err(not_yet("Docker Compose stacks", "M7 (scale)"));
    }
    if let Some(f) = &cfg.frontend {
        if f.mode == FrontendMode::Proxy {
            return Err(not_yet(
                "frontend proxy mode (dev servers)",
                "M4 (real frontends)",
            ));
        }
    }
    for b in &cfg.backends {
        if b.runtime == Runtime::Python {
            return Err(not_yet(
                &format!("Python backend `{}`", b.name),
                "M5 (Python and TypeScript backends)",
            ));
        }
    }
    Ok(())
}

fn collect_error_code(e: &CollectError) -> Code {
    match e {
        CollectError::ToolMissing(_) => Code::Environment,
        _ => Code::Environment,
    }
}

impl Stack {
    pub async fn start(
        project: &Project,
        worker: u32,
        logs: &Path,
        agents_dir: &Path,
        nonce: &str,
    ) -> Result<Stack> {
        let cfg = &project.cfg;
        let mut backends = Vec::new();
        let mut routes = Vec::new();
        for b in &cfg.backends {
            let port = match b.port {
                Some(p) => p,
                None => rs_collect::free_port().context("no free port for the backend")?,
            };
            let source_dir = project.source_dir(&b.source)?.to_path_buf();
            let launch = match (&b.entry, &b.start) {
                (Some(entry), _) => Launch::Entry(rs_config::normalize(&source_dir.join(entry))),
                (None, Some(cmd)) => {
                    Launch::Start(rs_config::fill_runtime(cmd, Some(port), worker))
                }
                (None, None) => {
                    return Err(fail(
                        Code::Usage,
                        format!("backend `{}` has no entry or start", b.name),
                    ));
                }
            };
            let ctx = StackCtx {
                name: b.name.clone(),
                worker,
                app_port: port,
                cwd: source_dir,
                root: project.backend_root(b)?,
                env: b
                    .env
                    .iter()
                    .map(|(k, v)| (k.clone(), rs_config::fill_runtime(v, Some(port), worker)))
                    .collect(),
                log_path: logs.join(format!("backend-{}-w{worker}.log", b.name)),
                agents_dir: agents_dir.to_path_buf(),
                ready_timeout: Duration::from_secs(b.ready_timeout_s),
            };
            let mut collector: Box<dyn Collector> = Box::new(NodeCollector::new(launch));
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
                collector,
                ctx,
                crashes: 0,
            });
        }

        let mut gcfg = GatewayConfig::new(nonce.to_string());
        if let Some(f) = &cfg.frontend {
            let source_dir: PathBuf = project.source_dir(&f.source)?.to_path_buf();
            gcfg.serve = Some(ServeConfig {
                dir: rs_config::normalize(&source_dir.join(&f.serve_dir)),
                index: f.index.clone(),
                source: f.source.clone(),
                root: rs_config::normalize(&source_dir.join(&f.root)),
                source_dir,
            });
        }
        gcfg.backends = routes;
        let gateway = Gateway::start(gcfg)
            .await
            .map_err(|e| fail(Code::Environment, e.to_string()))?;
        Ok(Stack {
            worker,
            gateway,
            backends,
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

    /// Names of backends whose process died.
    pub fn crashed(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for b in &mut self.backends {
            if !b.collector.healthy() {
                out.push(b.name.clone());
            }
        }
        out
    }

    /// Restart one backend on the same port.
    pub async fn restart(&mut self, name: &str) -> std::result::Result<(), CollectError> {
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
        self.gateway.shutdown().await;
    }
}
