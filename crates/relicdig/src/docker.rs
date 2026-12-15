// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Docker Compose stacks (docs/decisions/0014-docker-stacks.md).
//!
//! [`DockerRun::prepare`] runs once per run: it refuses remote engines, reads
//! the user's Compose model, checks the services the config names, builds
//! the images, and works out where each backend's code lives inside its
//! container. [`DockerStack::up`] runs once per worker: it writes
//! `runs/<id>/compose.w<N>.override.yml`, starts the Compose project
//! `rd-<run>-w<N>` and hands the stack attach collectors in place of local
//! processes. [`DockerStack::finish`] then waits for Compose, compares the
//! code inside each container with the repo, and waits for a Docker
//! frontend. At the end the project is taken down (or kept, with
//! `docker.keep`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use rd_collect::docker::checks::{self, SourceHash};
use rd_collect::docker::overrides::{EnvValue, Override, ServiceOverride};
use rd_collect::docker::{
    AGENT_PORT, AGENTS_MOUNT, Cli, Compose, ComposeEngine, ComposeModel, DockerNodeCollector,
    DockerPythonCollector, Engine, INSPECT_PORT, PathMap, Relay, TOKEN_VAR, Target, slug,
};
use rd_collect::proc::Proc;
use rd_collect::{CollectError, Collector};
use rd_config::{Backend, Config, DockerCli, Runtime};

use crate::exit::{Code, fail};
use crate::output::Out;
use crate::project::{Project, ProjectScan};

/// True when the config runs anything in Docker.
pub fn uses_docker(cfg: &Config) -> bool {
    cfg.docker.is_some()
        || cfg.backends.iter().any(|b| b.docker.is_some())
        || cfg.frontend.as_ref().is_some_and(|f| f.docker.is_some())
        || cfg.e2e.docker.is_some()
}

/// Refuse the Docker setups this build does not run, before anything starts.
pub fn check_supported(project: &Project) -> Result<()> {
    let cfg = &project.cfg;
    if let Some(e) = &cfg.e2e.docker {
        return Err(fail(
            Code::Usage,
            format!(
                "Playwright in a container (`e2e.docker.service: {}`) is not supported yet. Leave `e2e.docker` out: Playwright then runs on this machine and reaches the containers through their 127.0.0.1 ports (docs/decisions/0014-docker-stacks.md)",
                e.service
            ),
        ));
    }
    for (i, b) in cfg.backends.iter().enumerate() {
        if b.docker.is_some() && !matches!(b.runtime, Runtime::Node | Runtime::Python) {
            return Err(fail(
                Code::Usage,
                format!(
                    "backend[{i}] (`{}`): {} backends in Docker are not supported yet; only Node and Python backends run in Compose services. Run it locally with `entry:`",
                    b.name,
                    b.runtime.as_str()
                ),
            ));
        }
    }
    let mut seen = BTreeMap::new();
    let roles = cfg
        .backends
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            b.docker
                .as_ref()
                .map(|d| (format!("backend[{i}].docker"), d.service.clone()))
        })
        .chain(
            cfg.frontend
                .as_ref()
                .and_then(|f| f.docker.as_ref())
                .map(|d| ("frontend.docker".to_string(), d.service.clone())),
        );
    for (role, svc) in roles {
        if let Some(other) = seen.insert(svc.clone(), role.clone()) {
            return Err(fail(
                Code::Usage,
                format!(
                    "{role} and {other} both name service `{svc}`; each role needs its own service"
                ),
            ));
        }
    }
    Ok(())
}

/// The user's Compose files: `docker.compose`, or the files Compose itself
/// would read (`compose.yaml`, ..., and its `.override` file).
pub fn compose_files(cfg: &Config) -> Result<Vec<PathBuf>> {
    let listed = cfg
        .docker
        .as_ref()
        .map(|d| d.compose.clone())
        .unwrap_or_default();
    if !listed.is_empty() {
        let mut out = Vec::new();
        for f in listed {
            let p = rd_config::normalize(&cfg.dir.join(&f));
            if let Some(problem) = checks::compose_file_problem(&p) {
                return Err(fail(
                    Code::Usage,
                    format!("docker.compose: {problem} (paths are relative to the config file)"),
                ));
            }
            out.push(p);
        }
        return Ok(out);
    }
    for (base, over) in [
        ("compose.yaml", "compose.override.yaml"),
        ("compose.yml", "compose.override.yml"),
        ("docker-compose.yaml", "docker-compose.override.yaml"),
        ("docker-compose.yml", "docker-compose.override.yml"),
    ] {
        let p = cfg.dir.join(base);
        if p.is_file() {
            let mut out = vec![p];
            let o = cfg.dir.join(over);
            if o.is_file() {
                out.push(o);
            }
            return Ok(out);
        }
    }
    Err(fail(
        Code::Usage,
        format!(
            "the config runs services in Docker, but {} has no compose.yaml or docker-compose.yml; name the files with `docker: {{ compose: [docker-compose.yml] }}`",
            cfg.dir.display()
        ),
    ))
}

/// `path` written under `base` when both are the same folder on disk (Compose
/// reports resolved paths; the scan uses the config's).
fn rebase(path: &Path, base: &Path) -> PathBuf {
    let (Ok(p), Ok(b)) = (std::fs::canonicalize(path), std::fs::canonicalize(base)) else {
        return path.to_path_buf();
    };
    match p.strip_prefix(&b) {
        Ok(rel) => base.join(rel),
        Err(_) => path.to_path_buf(),
    }
}

fn collect_err(code: Code, context: &str, e: CollectError) -> anyhow::Error {
    let code = match e {
        CollectError::ToolMissing(_) | CollectError::Requirement(_) => Code::Environment,
        _ => code,
    };
    fail(code, format!("{context}: {e}"))
}

/// Run a Compose command whose output goes to `log`, waiting at most `timeout`.
async fn run_logged(c: &Compose, rest: &[&str], log: &Path, timeout: Duration) -> Result<()> {
    let mut p = c
        .spawn(rest, log)
        .map_err(|e| collect_err(Code::Environment, &format!("`{}`", c.display(rest)), e))?;
    let started = Instant::now();
    loop {
        if let Some(status) = p.exited() {
            if status == "0" {
                return Ok(());
            }
            return Err(fail(
                Code::Environment,
                format!(
                    "`{}` failed (exit {status}); last lines of {}:\n{}",
                    c.display(rest),
                    log.display(),
                    rd_collect::log_tail(log, 30)
                ),
            ));
        }
        if started.elapsed() > timeout {
            p.kill().await;
            return Err(fail(
                Code::Environment,
                format!(
                    "`{}` did not finish within {}s; see {}",
                    c.display(rest),
                    timeout.as_secs(),
                    log.display()
                ),
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// One backend that runs in a Compose service.
#[derive(Debug, Clone)]
struct DockerBackend {
    name: String,
    runtime: Runtime,
    service: String,
    port: u16,
    map: PathMap,
    container_root: String,
    container_dir: Option<String>,
    env: Vec<(String, String)>,
    files: Vec<SourceHash>,
    ready_timeout: Duration,
}

/// The frontend's dev server, when it runs in a Compose service.
#[derive(Debug, Clone)]
struct DockerFrontend {
    service: String,
    port: u16,
    ready: String,
    timeout: Duration,
    /// Container folder → folder here, for the dev server's map sources.
    path_map: Vec<(String, PathBuf)>,
}

/// What every worker's Docker stack shares; prepared once per run.
#[derive(Debug)]
pub struct DockerRun {
    run_id: String,
    run_dir: PathBuf,
    cli: Cli,
    program: PathBuf,
    files: Vec<PathBuf>,
    cwd: PathBuf,
    model: ComposeModel,
    keep: bool,
    agents: PathBuf,
    /// Image names for services the user's files build without naming them,
    /// so every worker and run shares one image instead of one per project.
    images: BTreeMap<String, String>,
    backends: Vec<DockerBackend>,
    frontend: Option<DockerFrontend>,
}

impl DockerRun {
    /// `None` when nothing runs in Docker.
    pub async fn prepare(
        project: &Project,
        scan: &ProjectScan,
        run_id: &str,
        run_dir: &Path,
        agents: &Path,
        out: &Out,
    ) -> Result<Option<DockerRun>> {
        let cfg = &project.cfg;
        if !uses_docker(cfg) {
            return Ok(None);
        }
        let settings = cfg.docker.clone();
        let cli = match settings.as_ref().map(|d| d.cli) {
            Some(DockerCli::Podman) => Cli::Podman,
            _ => Cli::Docker,
        };
        let keep = settings.as_ref().is_some_and(|d| d.keep);
        let build = settings.as_ref().is_none_or(|d| d.build);
        if let Some(p) = checks::remote_host_problem(std::env::var("DOCKER_HOST").ok().as_deref()) {
            return Err(fail(Code::Environment, p));
        }
        let program = Compose::locate(cli).map_err(|_| {
            fail(
                Code::Environment,
                format!(
                    "`{}` was not found on PATH; Docker stacks need Docker with Compose v2 (or Podman with `docker.cli: podman`)",
                    cli.program()
                ),
            )
        })?;
        let files = compose_files(cfg)?;
        let base = Compose {
            cli,
            program: program.clone(),
            project: format!("rd-{}", slug(run_id)),
            files: files.clone(),
            cwd: cfg.dir.clone(),
            env: vec![("RD_WORKER".into(), "0".into())],
        };
        if let Some(host) = checks::context_host(&base).await {
            if let Some(p) = checks::remote_host_problem(Some(&host)) {
                return Err(fail(Code::Environment, p));
            }
        }
        checks::server_version(&base)
            .await
            .map_err(|e| collect_err(Code::Environment, "Docker", e))?;
        let text = base
            .run(&["config", "--format", "json"], Duration::from_secs(120))
            .await
            .map_err(|e| collect_err(Code::Usage, "the Compose files do not load", e))?;
        let model = rd_collect::docker::model::parse(&text)
            .map_err(|e| fail(Code::Environment, format!("`docker compose config`: {e}")))?;

        let mut roles: Vec<(String, String)> = Vec::new();
        for (i, b) in cfg.backends.iter().enumerate() {
            if let Some(d) = &b.docker {
                roles.push((format!("backend[{i}].docker"), d.service.clone()));
            }
        }
        if let Some(d) = cfg.frontend.as_ref().and_then(|f| f.docker.as_ref()) {
            roles.push(("frontend.docker".into(), d.service.clone()));
        }
        let role_refs: Vec<(&str, &str)> = roles
            .iter()
            .map(|(r, s)| (r.as_str(), s.as_str()))
            .collect();
        let problems = checks::service_problems(&model, &role_refs);
        if !problems.is_empty() {
            return Err(fail(Code::Usage, problems.join("\n")));
        }
        if cli == Cli::Docker {
            let needs_tags = model
                .services
                .values()
                .any(|s| s.has_ports || s.container_name.is_some());
            let v = checks::compose_version(&base)
                .await
                .map_err(|e| collect_err(Code::Environment, "Docker Compose", e))?;
            if let Some(p) = checks::compose_version_problem(&v, needs_tags) {
                return Err(fail(Code::Environment, p));
            }
        }

        let dir_tag = &rd_model::sha12(&cfg.dir.display().to_string())[..6];
        let images: BTreeMap<String, String> = model
            .services
            .iter()
            .filter(|(_, s)| s.is_built() && s.image.is_none())
            .map(|(n, _)| {
                (
                    n.clone(),
                    format!("rd-{}-{dir_tag}-{}", slug(&cfg.project), slug(n)),
                )
            })
            .collect();
        let logs = run_dir.join("logs");
        let any_built = model.services.values().any(|s| s.is_built());
        let builder = if !any_built {
            None
        } else if images.is_empty() {
            Some(base.clone())
        } else {
            let o = Override {
                comment: vec![format!(
                    "Written by RelicDig for run {run_id}: names the images it builds."
                )],
                services: images
                    .iter()
                    .map(|(n, i)| ServiceOverride {
                        name: n.clone(),
                        image: Some(i.clone()),
                        ..Default::default()
                    })
                    .collect(),
            };
            let path = run_dir.join("compose.build.yml");
            std::fs::write(&path, o.render()).map_err(|e| {
                fail(
                    Code::Environment,
                    format!("cannot write {}: {e}", path.display()),
                )
            })?;
            let mut c = base.clone();
            c.files.push(path);
            Some(c)
        };
        if let (true, Some(c)) = (build, &builder) {
            let log = logs.join("docker-build.log");
            let built: Vec<&str> = model
                .services
                .iter()
                .filter(|(_, s)| s.is_built())
                .map(|(n, _)| n.as_str())
                .collect();
            out.line(&format!(
                "      building images: {} (log {})",
                built.join(", "),
                log.display()
            ));
            run_logged(c, &["build"], &log, Duration::from_secs(3600)).await?;
        }

        let mut backends = Vec::new();
        for (i, b) in cfg.backends.iter().enumerate() {
            let Some(d) = &b.docker else { continue };
            let svc = &model.services[&d.service];
            let source_dir = project.source_dir(&b.source)?.to_path_buf();
            let root = project.backend_root(b)?;
            let map = if d.path_map.is_empty() {
                let mut map = PathMap::new();
                for bind in &svc.binds {
                    map.insert(&bind.target, rebase(&bind.source, &source_dir));
                }
                if map.to_container(&root).is_none() {
                    let workdir = match &svc.working_dir {
                        Some(w) => w.clone(),
                        None => {
                            let image = svc
                                .image
                                .clone()
                                .or_else(|| images.get(&d.service).cloned())
                                .unwrap_or_default();
                            let builds = builder.as_ref().filter(|_| svc.is_built());
                            image_workdir(&base, builds, &d.service, &image, &logs).await?
                        }
                    };
                    let host = svc
                        .build_context
                        .as_deref()
                        .map(|c| rebase(c, &source_dir))
                        .unwrap_or_else(|| source_dir.clone());
                    map.insert(&workdir, host);
                }
                map
            } else {
                let mut map = PathMap::new();
                for (container, repo) in &d.path_map {
                    map.insert(container, rd_config::normalize(&source_dir.join(repo)));
                }
                map
            };
            let container_root = map.to_container(&root).ok_or_else(|| {
                fail(
                    Code::Usage,
                    format!(
                        "backend[{i}] (`{}`): cannot tell where {} is inside service `{}` (mapped: {}). Set `backend[{i}].docker.path_map`, e.g. `path_map: {{ /app: . }}` (container folder: folder relative to the config)",
                        b.name,
                        root.display(),
                        d.service,
                        describe(&map)
                    ),
                )
            })?;
            let container_dir = map.to_container(&source_dir);
            let mut files = Vec::new();
            for f in scan
                .backends
                .iter()
                .filter(|(n, _)| n == &b.name)
                .flat_map(|(_, fs)| fs)
            {
                let abs = project.source_dir(&f.source)?.join(&f.path);
                let Some(container) = map.to_container(&abs) else {
                    continue;
                };
                let bytes = std::fs::read(&abs).map_err(|e| {
                    fail(
                        Code::Environment,
                        format!("cannot read {}: {e}", abs.display()),
                    )
                })?;
                files.push(SourceHash {
                    name: f.path.clone(),
                    container,
                    sha256: rd_model::sha256_hex(&bytes),
                });
            }
            tracing::info!(backend = %b.name, service = %d.service, map = %describe(&map), root = %container_root, "docker path map");
            backends.push(DockerBackend {
                name: b.name.clone(),
                runtime: b.runtime,
                service: d.service.clone(),
                port: d.port,
                map,
                container_root,
                container_dir,
                env: b.env.clone(),
                files,
                ready_timeout: Duration::from_secs(b.ready_timeout_s),
            });
        }
        let frontend = match cfg.frontend.as_ref() {
            Some(f) => match f.docker.as_ref() {
                Some(d) => Some(DockerFrontend {
                    service: d.service.clone(),
                    port: d.port,
                    ready: f
                        .proxy
                        .as_ref()
                        .map_or_else(|| "/".to_string(), |p| p.ready.clone()),
                    timeout: Duration::from_secs(
                        f.proxy.as_ref().map_or(120, |p| p.ready_timeout_s),
                    ),
                    path_map: frontend_path_map(
                        d,
                        model.services.get(&d.service),
                        project.source_dir(&f.source)?,
                    ),
                }),
                None => None,
            },
            None => None,
        };
        Ok(Some(DockerRun {
            run_id: run_id.to_string(),
            run_dir: run_dir.to_path_buf(),
            cli,
            program,
            files,
            cwd: cfg.dir.clone(),
            model,
            keep,
            agents: agents.to_path_buf(),
            images,
            backends,
            frontend,
        }))
    }

    /// The override file for one worker.
    fn override_for(&self, worker: u32) -> Override {
        let mut services = Vec::new();
        for (name, svc) in &self.model.services {
            let mut o = ServiceOverride {
                name: name.clone(),
                image: self.images.get(name).cloned(),
                replace_ports: svc.has_ports,
                reset_container_name: svc.container_name.is_some(),
                ..Default::default()
            };
            if let Some(b) = self.backends.iter().find(|b| &b.service == name) {
                let collector = if b.runtime == Runtime::Python {
                    AGENT_PORT
                } else {
                    INSPECT_PORT
                };
                o.publish = vec![b.port, collector];
                o.agents = Some(self.agents.clone());
                o.environment = backend_env(b, svc, worker);
            } else if let Some(f) = self.frontend.as_ref().filter(|f| &f.service == name) {
                o.publish = vec![f.port];
                o.environment = vec![("RD_WORKER".into(), EnvValue::Literal(worker.to_string()))];
            }
            services.push(o);
        }
        Override {
            comment: vec![
                format!(
                    "Written by RelicDig for run {}, worker {worker}; layered over your Compose files with -f.",
                    self.run_id
                ),
                "Your own files are never changed. RELICDIG_DOCKER_TOKEN is passed to Compose, not stored here."
                    .into(),
            ],
            services,
        }
    }
}

/// Where the frontend's container paths are here: `frontend.docker.path_map`
/// (relative to the frontend's source folder) when set, else the service's
/// bind mounts and `working_dir` (its build context, or the source folder).
fn frontend_path_map(
    d: &rd_config::RawRoleDocker,
    svc: Option<&rd_collect::docker::Service>,
    source_dir: &Path,
) -> Vec<(String, PathBuf)> {
    let mut map = PathMap::new();
    if d.path_map.is_empty() {
        for bind in svc.iter().flat_map(|s| &s.binds) {
            map.insert(&bind.target, rebase(&bind.source, source_dir));
        }
        if let Some(w) = svc.and_then(|s| s.working_dir.as_ref()) {
            if map.to_host(w).is_none() {
                let host = svc
                    .and_then(|s| s.build_context.as_deref())
                    .map(|c| rebase(c, source_dir))
                    .unwrap_or_else(|| source_dir.to_path_buf());
                map.insert(w, host);
            }
        }
    } else {
        for (container, repo) in &d.path_map {
            map.insert(container, rd_config::normalize(&source_dir.join(repo)));
        }
    }
    map.entries().to_vec()
}

fn describe(map: &PathMap) -> String {
    if map.is_empty() {
        return "nothing".into();
    }
    map.entries()
        .iter()
        .map(|(c, h)| format!("{c} -> {}", h.display()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The image's `WORKDIR`, building (`builder`: the service is built) or
/// pulling the image first if it is not there yet.
async fn image_workdir(
    base: &Compose,
    builder: Option<&Compose>,
    service: &str,
    image: &str,
    logs: &Path,
) -> Result<String> {
    async fn inspect(c: &Compose, image: &str) -> Option<String> {
        let o = c
            .engine_output(
                &[
                    "image",
                    "inspect",
                    "--format",
                    "{{json .Config.WorkingDir}}",
                    image,
                ],
                Duration::from_secs(60),
            )
            .await
            .ok()?;
        if !o.status.success() {
            return None;
        }
        let w: String = serde_json::from_slice(&o.stdout).ok()?;
        Some(if w.is_empty() { "/".into() } else { w })
    }
    if let Some(w) = inspect(base, image).await {
        return Ok(w);
    }
    let log = logs.join("docker-build.log");
    match builder {
        Some(b) => run_logged(b, &["build", service], &log, Duration::from_secs(3600)).await?,
        None => run_logged(base, &["pull", service], &log, Duration::from_secs(1800)).await?,
    }
    inspect(base, image).await.ok_or_else(|| {
        fail(
            Code::Environment,
            format!(
                "cannot read the working folder of image `{image}` (service `{service}`); set `docker.path_map` for its backend"
            ),
        )
    })
}

/// The agent's environment for one backend service.
fn backend_env(
    b: &DockerBackend,
    svc: &rd_collect::docker::Service,
    worker: u32,
) -> Vec<(String, EnvValue)> {
    let lit = |s: &str| EnvValue::Literal(s.to_string());
    let own: Vec<(String, String)> = b
        .env
        .iter()
        .map(|(k, v)| (k.clone(), rd_config::fill_runtime(v, Some(b.port), worker)))
        .collect();
    let set = |k: &str| {
        own.iter()
            .rev()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.clone())
            .or_else(|| svc.env(k).map(String::from))
    };
    let mut env: Vec<(String, EnvValue)> = own
        .iter()
        .filter(|(k, _)| k != "NODE_OPTIONS" && k != "PYTHONPATH")
        .map(|(k, v)| (k.clone(), lit(v)))
        .collect();
    match b.runtime {
        Runtime::Python => {
            let path = match set("PYTHONPATH").filter(|p| !p.is_empty()) {
                Some(p) => format!("{AGENTS_MOUNT}/python:{p}"),
                None => format!("{AGENTS_MOUNT}/python"),
            };
            env.push(("PYTHONPATH".into(), lit(&path)));
            env.push(("RELICDIG_AGENT_HOST".into(), lit("0.0.0.0")));
            env.push(("RELICDIG_AGENT_PORT".into(), lit(&AGENT_PORT.to_string())));
            env.push(("RELICDIG_SOURCE".into(), lit(&b.container_root)));
            env.push((
                "RELICDIG_TOKEN".into(),
                EnvValue::Reference(format!("${{{TOKEN_VAR}}}")),
            ));
            if set("PYTHONUNBUFFERED").is_none() {
                env.push(("PYTHONUNBUFFERED".into(), lit("1")));
            }
        }
        _ => {
            let boot = format!("--require {AGENTS_MOUNT}/node/boot.cjs");
            let opts = match set("NODE_OPTIONS").filter(|o| !o.is_empty()) {
                Some(o) => format!("{o} {boot}"),
                None => boot,
            };
            env.push(("NODE_OPTIONS".into(), lit(&opts)));
            env.push(("RELICDIG_INSPECT_HOST".into(), lit("0.0.0.0")));
            env.push((
                "RELICDIG_INSPECT_PORT".into(),
                lit(&INSPECT_PORT.to_string()),
            ));
            env.push(("RELICDIG_BACKEND_ROOT".into(), lit(&b.container_root)));
            if let Some(d) = &b.container_dir {
                env.push(("RELICDIG_BACKEND_DIR".into(), lit(d)));
            }
        }
    }
    env.push(("RD_WORKER".into(), lit(&worker.to_string())));
    if set("PORT").is_none() {
        env.push(("PORT".into(), lit(&b.port.to_string())));
    }
    env
}

/// The frontend's Compose service in one worker's stack.
#[derive(Debug)]
struct FrontendRuntime {
    spec: DockerFrontend,
    relay: Relay,
    log: PathBuf,
    started_at: Option<String>,
    crashes: u32,
}

/// One worker's Compose project.
#[derive(Debug)]
pub struct DockerStack {
    pub project: String,
    pub override_file: PathBuf,
    engine: Arc<ComposeEngine>,
    up: Option<Proc>,
    up_log: PathBuf,
    keep: bool,
    stopped: bool,
    token: String,
    backends: Vec<(DockerBackend, Target, Relay)>,
    frontend: Option<FrontendRuntime>,
}

impl Drop for DockerStack {
    fn drop(&mut self) {
        // A stack that failed half-way (or a panic) must not leave containers behind.
        if !self.stopped && !self.keep {
            let args =
                self.engine
                    .compose
                    .args(&["down", "-v", "--remove-orphans", "--timeout", "2"]);
            let _ = std::process::Command::new(&self.engine.compose.program)
                .args(args)
                .current_dir(&self.engine.compose.cwd)
                .envs(self.engine.compose.env.iter().map(|(k, v)| (k, v)))
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
}

impl DockerStack {
    /// Write the worker's override and start its Compose project. Returns
    /// once the role services' containers run; the collectors attach next.
    pub async fn up(run: &DockerRun, worker: u32, logs: &Path) -> Result<DockerStack> {
        let project = format!("rd-{}-w{worker}", slug(&run.run_id));
        let override_file = run.run_dir.join(format!("compose.w{worker}.override.yml"));
        std::fs::write(&override_file, run.override_for(worker).render()).map_err(|e| {
            fail(
                Code::Environment,
                format!("cannot write {}: {e}", override_file.display()),
            )
        })?;
        let token = uuid::Uuid::new_v4().simple().to_string();
        let mut files = run.files.clone();
        files.push(override_file.clone());
        let compose = Compose {
            cli: run.cli,
            program: run.program.clone(),
            project: project.clone(),
            files,
            cwd: run.cwd.clone(),
            env: vec![
                (TOKEN_VAR.into(), token.clone()),
                // The user's files may use `${RD_WORKER}` too.
                ("RD_WORKER".into(), worker.to_string()),
            ],
        };
        let engine = Arc::new(ComposeEngine::new(compose));
        let up_log = logs.join(format!("docker-up-w{worker}.log"));
        let up = engine
            .compose
            .spawn(&["up", "-d", "--wait"], &up_log)
            .map_err(|e| collect_err(Code::Environment, "docker compose up", e))?;
        let mut backends = Vec::new();
        for b in &run.backends {
            let relay = Relay::start(Arc::new(AtomicU16::new(0)))
                .await
                .map_err(|e| fail(Code::Environment, format!("no port for a relay: {e}")))?;
            let target = Target {
                engine: engine.clone() as Arc<dyn Engine>,
                service: b.service.clone(),
                app_port: b.port,
                map: b.map.clone(),
                app_host_port: relay.target.clone(),
            };
            backends.push((b.clone(), target, relay));
        }
        let frontend = match &run.frontend {
            Some(f) => Some(FrontendRuntime {
                spec: f.clone(),
                relay: Relay::start(Arc::new(AtomicU16::new(0)))
                    .await
                    .map_err(|e| fail(Code::Environment, format!("no port for a relay: {e}")))?,
                log: logs.join(format!("frontend-w{worker}.log")),
                started_at: None,
                crashes: 0,
            }),
            None => None,
        };
        let mut stack = DockerStack {
            project,
            override_file,
            engine,
            up: Some(up),
            up_log,
            keep: run.keep,
            stopped: false,
            token,
            backends,
            frontend,
        };
        stack.wait_for_containers().await?;
        for name in run.model.services.keys() {
            let log = if let Some((b, _, _)) =
                stack.backends.iter().find(|(b, _, _)| &b.service == name)
            {
                logs.join(format!("backend-{}-w{worker}.log", b.name))
            } else if let Some(f) = stack.frontend.as_ref().filter(|f| &f.spec.service == name) {
                f.log.clone()
            } else {
                logs.join(format!("docker-{}-w{worker}.log", slug(name)))
            };
            stack
                .engine
                .follow_logs(name, &log, None)
                .map_err(|e| collect_err(Code::Environment, "docker compose logs", e))?;
        }
        Ok(stack)
    }

    /// The failure of `docker compose up`, if it has failed.
    fn up_failed(&mut self) -> Option<String> {
        let status = self.up.as_mut()?.exited()?;
        (status != "0").then_some(status)
    }

    fn up_error(&self, status: &str, extra: String) -> anyhow::Error {
        fail(
            Code::Environment,
            format!(
                "`docker compose up` failed for project {} (exit {status}); last lines of {}:\n{}{extra}",
                self.project,
                self.up_log.display(),
                rd_collect::log_tail(&self.up_log, 30)
            ),
        )
    }

    /// The log lines of each Python service whose agent stopped the app for
    /// want of coverage.py: that is a missing requirement (exit 3).
    async fn coverage_missing(&self) -> Option<String> {
        for (b, _, _) in self
            .backends
            .iter()
            .filter(|(b, _, _)| b.runtime == Runtime::Python)
        {
            let logs = self.engine.compose.logs(&b.service, 50).await;
            if let Some(line) = logs
                .lines()
                .find(|l| l.contains("coverage>=7.4 is required"))
            {
                return Some(format!(
                    "backend `{}` (service `{}`): {}. Install it in the image, e.g. add `coverage>=7.4` to the requirements it installs",
                    b.name,
                    b.service,
                    line.trim().trim_start_matches("RelicDig agent: ")
                ));
            }
        }
        None
    }

    /// Wait until every backend service has its container (or `up` fails):
    /// by then Compose has pulled and built what it needs, so the collectors'
    /// `ready_timeout_s` only covers start-up. Containers that wait for a
    /// dependency's healthcheck start later; the collectors wait for them.
    async fn wait_for_containers(&mut self) -> Result<()> {
        let services: Vec<String> = self
            .backends
            .iter()
            .map(|(b, _, _)| b.service.clone())
            .collect();
        let mut up_done_at: Option<Instant> = None;
        loop {
            if let Some(status) = self.up_failed() {
                if let Some(msg) = self.coverage_missing().await {
                    return Err(fail(Code::Environment, msg));
                }
                return Err(self.up_error(&status, String::new()));
            }
            let mut waiting = Vec::new();
            for svc in &services {
                match self.engine.state(svc).await {
                    Ok(Some(s)) if !s.ended() => {}
                    Ok(Some(s)) => {
                        if let Some(msg) = self.coverage_missing().await {
                            return Err(fail(Code::Environment, msg));
                        }
                        let logs = self.engine.compose.logs(svc, 50).await;
                        return Err(fail(
                            Code::Environment,
                            format!(
                                "service `{svc}` stopped at start-up (exit {}); its last log lines:\n{logs}",
                                s.exit_code
                            ),
                        ));
                    }
                    _ => waiting.push(svc.clone()),
                }
            }
            if waiting.is_empty() {
                return Ok(());
            }
            // While `up` runs it pulls, builds and creates containers; after it
            // finished, a service with no container is a failure.
            if self.up.as_mut().and_then(Proc::exited).is_some() {
                let at = *up_done_at.get_or_insert_with(Instant::now);
                if at.elapsed() > Duration::from_secs(30) {
                    return Err(self.up_error(
                        "0",
                        format!("\nservices with no container: {}", waiting.join(", ")),
                    ));
                }
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }

    /// The collector for a backend that runs in this stack, and the port of
    /// the relay in front of its app (the gateway's upstream).
    pub fn collector(&self, b: &Backend) -> Option<(Box<dyn Collector>, u16)> {
        let (db, target, relay) = self.backends.iter().find(|(d, _, _)| d.name == b.name)?;
        let c: Box<dyn Collector> = match db.runtime {
            Runtime::Python => Box::new(DockerPythonCollector::new(
                target.clone(),
                self.token.clone(),
            )),
            _ => Box::new(DockerNodeCollector::new(target.clone())),
        };
        Some((c, relay.port))
    }

    /// Container folder → folder here, for a backend that runs in this stack;
    /// empty for any other name. A dev server in a container writes container
    /// paths into its browser maps too.
    pub fn path_map_of(&self, name: &str) -> Vec<(String, PathBuf)> {
        self.backends
            .iter()
            .find(|(d, _, _)| d.name == name)
            .map(|(d, _, _)| d.map.entries().to_vec())
            .unwrap_or_default()
    }

    /// After the collectors attached: wait for `up` (it waits for the
    /// services' healthchecks), compare the code in each container with the
    /// repo, and wait for a Docker frontend to answer.
    pub async fn finish(&mut self) -> Result<()> {
        let limit = self
            .backends
            .iter()
            .map(|(b, _, _)| b.ready_timeout)
            .max()
            .unwrap_or_default()
            + Duration::from_secs(300);
        let started = Instant::now();
        while let Some(up) = self.up.as_mut() {
            if let Some(status) = up.exited() {
                if status != "0" {
                    return Err(self.up_error(&status, String::new()));
                }
                self.up = None;
                break;
            }
            if started.elapsed() > limit {
                return Err(fail(
                    Code::Environment,
                    format!(
                        "`docker compose up --wait` for project {} did not finish within {}s: a healthcheck never passed? See {}",
                        self.project,
                        limit.as_secs(),
                        self.up_log.display()
                    ),
                ));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        self.verify_sources().await?;
        if self.frontend.is_some() {
            self.attach_frontend().await?;
        }
        Ok(())
    }

    /// The image/commit check: every scanned file of a backend must be the
    /// same inside its container as in the repo, or the report would
    /// describe code that did not run.
    async fn verify_sources(&self) -> Result<()> {
        for (b, _, _) in &self.backends {
            if b.files.is_empty() {
                continue;
            }
            let paths: Vec<String> = b.files.iter().map(|f| f.container.clone()).collect();
            let found = self
                .engine
                .compose
                .hash_files(
                    &b.service,
                    &paths,
                    &checks::hash_fallbacks(b.runtime.as_str()),
                )
                .await
                .map_err(|e| collect_err(Code::Environment, &format!("backend `{}`", b.name), e))?;
            let bad = checks::compare_hashes(&b.files, &found);
            if bad.is_empty() {
                continue;
            }
            let shown: Vec<String> = bad
                .iter()
                .take(20)
                .map(|(name, why)| format!("  {name} ({why})"))
                .collect();
            let more = if bad.len() > 20 {
                format!("\n  … and {} more", bad.len() - 20)
            } else {
                String::new()
            };
            return Err(fail(
                Code::Environment,
                format!(
                    "backend `{}`: the code inside service `{}` is not the code in the repo, so the report would describe code that did not run. {} of {} files:\n{}{more}\nRebuild the image (`docker.build: true`, the default), bind-mount the code, or fix `docker.path_map` if the paths are wrong (mapped: {})",
                    b.name,
                    b.service,
                    bad.len(),
                    b.files.len(),
                    shown.join("\n"),
                    describe(&b.map)
                ),
            ));
        }
        Ok(())
    }

    async fn attach_frontend(&mut self) -> Result<()> {
        let Some(f) = self.frontend.as_mut() else {
            return Ok(());
        };
        let started = Instant::now();
        let svc = f.spec.service.clone();
        loop {
            let state = self.engine.state(&svc).await.ok().flatten();
            if let Some(s) = state.as_ref().filter(|s| s.ended()) {
                return Err(fail(
                    Code::Environment,
                    format!(
                        "the frontend's service `{svc}` stopped (exit {}); its last log lines:\n{}",
                        s.exit_code,
                        self.engine.compose.logs(&svc, 50).await
                    ),
                ));
            }
            if let Some(s) = state.filter(|s| s.running) {
                if let Ok(Some(port)) = self.engine.published(&svc, f.spec.port).await {
                    f.relay.target.store(port, Ordering::SeqCst);
                    let url = format!("http://127.0.0.1:{port}");
                    if let Some(code) = rd_gateway::upstream_status(&url, &f.spec.ready).await {
                        if (200..300).contains(&code) {
                            f.started_at = Some(s.started_at);
                            return Ok(());
                        }
                    }
                }
            }
            if started.elapsed() > f.spec.timeout {
                return Err(fail(
                    Code::Environment,
                    format!(
                        "the frontend's service `{svc}` did not answer {} with a 2xx on port {} within {}s; it must listen on 0.0.0.0:{} inside the container. Last log lines:\n{}",
                        f.spec.ready,
                        f.spec.port,
                        f.spec.timeout.as_secs(),
                        f.spec.port,
                        self.engine.compose.logs(&svc, 50).await
                    ),
                ));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// The gateway's upstream for a frontend in Docker (proxy mode).
    pub fn frontend_upstream(&self) -> Option<String> {
        self.frontend
            .as_ref()
            .map(|f| format!("http://127.0.0.1:{}", f.relay.port))
    }

    /// Proxy mode in front of the frontend's service: the upstream is the
    /// relay to its published port. [`DockerStack::finish`] waits for it.
    pub fn frontend_proxy(
        &self,
        project: &Project,
        originals: &Arc<rd_gateway::Originals>,
    ) -> Result<Option<(rd_gateway::ProxyConfig, String, Duration)>> {
        let (Some(f), Some(upstream), Some(rt)) = (
            project.cfg.frontend.as_ref(),
            self.frontend_upstream(),
            self.frontend.as_ref(),
        ) else {
            return Ok(None);
        };
        let source_dir = project.source_dir(&f.source)?.to_path_buf();
        Ok(Some((
            rd_gateway::ProxyConfig {
                upstream,
                source: f.source.clone(),
                root: rd_config::normalize(&source_dir.join(&f.root)),
                source_dir,
                sourcemaps: f.sourcemaps,
                keep_devtools_maps: f.keep_devtools_maps,
                originals: originals.clone(),
                path_map: rt.spec.path_map.clone(),
                linked_backend: None,
            },
            rt.spec.ready.clone(),
            rt.spec.timeout,
        )))
    }

    pub fn has_frontend(&self) -> bool {
        self.frontend.is_some()
    }

    pub fn frontend_log(&self) -> Option<PathBuf> {
        self.frontend.as_ref().map(|f| f.log.clone())
    }

    /// False once the frontend's container stopped or restarted on its own.
    pub fn frontend_alive(&self) -> bool {
        let Some(f) = &self.frontend else { return true };
        match self.engine.state_now(&f.spec.service) {
            Ok(Some(s)) => s.running && Some(&s.started_at) == f.started_at.as_ref(),
            Ok(None) => false,
            Err(_) => true,
        }
    }

    pub fn note_frontend_crash(&mut self) -> u32 {
        self.frontend.as_mut().map_or(0, |f| {
            f.crashes += 1;
            f.crashes
        })
    }

    pub async fn restart_frontend(&mut self) -> Result<()> {
        let Some(svc) = self.frontend.as_ref().map(|f| f.spec.service.clone()) else {
            return Ok(());
        };
        self.engine
            .restart(&svc)
            .await
            .map_err(|e| collect_err(Code::Environment, "restarting the frontend", e))?;
        self.attach_frontend().await
    }

    /// The command that removes a kept project.
    pub fn keep_notice(&self) -> Option<String> {
        self.keep.then(|| {
            format!(
                "docker.keep: the containers of {} keep running; remove them with: {} compose -p {} down -v --remove-orphans",
                self.project,
                self.engine.compose.cli.program(),
                self.project
            )
        })
    }

    /// Stop copying logs and take the project down (unless `docker.keep`).
    pub async fn stop(mut self) {
        self.engine.stop_logs().await;
        if let Some(mut up) = self.up.take() {
            up.kill().await;
        }
        if !self.keep {
            let log = self.up_log.with_file_name(
                self.up_log
                    .file_name()
                    .map(|n| n.to_string_lossy().replace("docker-up", "docker-down"))
                    .unwrap_or_else(|| "docker-down.log".into()),
            );
            if let Err(e) = run_logged(
                &self.engine.compose,
                &["down", "-v", "--remove-orphans", "--timeout", "2"],
                &log,
                Duration::from_secs(300),
            )
            .await
            {
                tracing::warn!("taking the Compose project down failed: {e:#}");
            }
        }
        self.stopped = true;
    }
}
