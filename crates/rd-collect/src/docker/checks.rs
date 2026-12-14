// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Checks that the start of every Docker run makes, and that `doctor` (M9)
//! can call one by one: engine and Compose versions, a local engine, the
//! services named in the config, coverage.py inside Python images, and the
//! source files inside containers.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use super::compose::{Cli, Compose};
use super::model::{self, ComposeModel};
use crate::{CollectError, Result};

/// Oldest Docker Compose that works without the `!override`/`!reset` tags.
pub const MIN_COMPOSE: (u64, u64, u64) = (2, 17, 0);
/// Oldest Docker Compose that reads `!override` and `!reset`, which the
/// override needs when the user's files publish ports or name containers.
pub const MIN_COMPOSE_TAGS: (u64, u64, u64) = (2, 24, 4);

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).trim().to_string()
}

/// Why a Docker host can't be used, if it can't. RelicDig connects to the
/// ports Compose publishes on `127.0.0.1`, so the engine must run on this
/// machine (or in its own VM, as Docker Desktop and Podman machines do).
pub fn remote_host_problem(host: Option<&str>) -> Option<String> {
    let host = host.map(str::trim).filter(|h| !h.is_empty())?;
    let lower = host.to_ascii_lowercase();
    if lower.starts_with("unix://") || lower.starts_with("npipe://") || lower.starts_with("fd://") {
        return None;
    }
    if let Some(rest) = lower.strip_prefix("tcp://") {
        let h = rest.split('/').next().unwrap_or(rest);
        let name = match h.rsplit_once(':') {
            Some((n, p)) if p.bytes().all(|b| b.is_ascii_digit()) => n,
            _ => h,
        };
        if matches!(name, "127.0.0.1" | "localhost" | "[::1]" | "::1") {
            return None;
        }
    }
    Some(format!(
        "the Docker host `{host}` is remote; RelicDig reaches containers through ports published on this machine's 127.0.0.1, so remote engines (DOCKER_HOST=ssh://..., tcp://<other host>) are not supported. Use a local engine (Docker Desktop, Docker Engine, Podman)"
    ))
}

/// `docker compose version --short`.
pub async fn compose_version(c: &Compose) -> Result<String> {
    let o = c
        .engine_output(&["compose", "version", "--short"], Duration::from_secs(30))
        .await?;
    if !o.status.success() {
        return Err(CollectError::ToolMissing(format!(
            "{} compose (Docker Compose v2: {})",
            c.cli.program(),
            text(&o.stderr)
        )));
    }
    Ok(text(&o.stdout))
}

/// What is wrong with a Compose version, if anything.
pub fn compose_version_problem(version: &str, needs_tags: bool) -> Option<String> {
    let Some(v) = model::parse_version(version) else {
        return Some(format!(
            "cannot read the Docker Compose version `{version}`"
        ));
    };
    if v.0 < 2 {
        return Some(format!(
            "Docker Compose {version} is v1; RelicDig needs Compose v2 (`docker compose`)"
        ));
    }
    let (min, why) = if needs_tags {
        (
            MIN_COMPOSE_TAGS,
            " (your Compose files publish ports or name containers, which the override replaces with `!override`/`!reset`)",
        )
    } else {
        (MIN_COMPOSE, "")
    };
    (v < min).then(|| {
        format!(
            "Docker Compose {version} is too old; RelicDig needs {}.{}.{} or later{why}",
            min.0, min.1, min.2
        )
    })
}

/// The engine's server version; an error when the daemon (or the Podman
/// machine) is not running.
pub async fn server_version(c: &Compose) -> Result<String> {
    let args: &[&str] = match c.cli {
        Cli::Docker => &["version", "--format", "{{.Server.Version}}"],
        // `podman info` fails the same way when the Podman machine is down.
        Cli::Podman => &["info", "--format", "{{.Version.Version}}"],
    };
    let o = c.engine_output(args, Duration::from_secs(30)).await?;
    let v = text(&o.stdout);
    if !o.status.success() || v.is_empty() {
        return Err(CollectError::Docker(format!(
            "cannot reach the {} engine: {}",
            c.cli.program(),
            text(&o.stderr)
        )));
    }
    Ok(v)
}

/// The Docker endpoint of the current context (`docker context inspect`).
pub async fn context_host(c: &Compose) -> Option<String> {
    if c.cli != Cli::Docker {
        return None;
    }
    let o = c
        .engine_output(
            &[
                "context",
                "inspect",
                "--format",
                "{{.Endpoints.docker.Host}}",
            ],
            Duration::from_secs(30),
        )
        .await
        .ok()?;
    o.status.success().then(|| text(&o.stdout))
}

/// Problems with the services a config names: missing, run on the host
/// network (ports can't be published), or run as several replicas.
pub fn service_problems(model: &ComposeModel, roles: &[(&str, &str)]) -> Vec<String> {
    let mut out = Vec::new();
    for (role, svc) in roles {
        match model.services.get(*svc) {
            None => {
                let known: Vec<&str> = model.services.keys().map(String::as_str).collect();
                out.push(format!(
                    "{role}: the Compose files have no service `{svc}` (services: {}; a service behind a profile that is not active does not count)",
                    if known.is_empty() { "none".into() } else { known.join(", ") }
                ));
            }
            Some(s) => {
                if s.network_mode.as_deref() == Some("host") {
                    out.push(format!(
                        "{role}: service `{svc}` uses `network_mode: host`, so its ports can't be published per worker; remove it for RelicDig's runs"
                    ));
                }
                if s.replicas.is_some_and(|r| r > 1) {
                    out.push(format!(
                        "{role}: service `{svc}` runs {} replicas; RelicDig measures one process per backend, so set 1",
                        s.replicas.unwrap_or_default()
                    ));
                }
            }
        }
    }
    out
}

/// True when the service's image has coverage.py 7.4 or later
/// (`docker compose run --rm <svc> python -c ...`).
pub async fn python_has_coverage(c: &Compose, service: &str) -> Result<bool> {
    let o = c
        .output(
            &[
                "run",
                "--rm",
                "--no-deps",
                "-T",
                "-e",
                "RELICDIG_AGENT_PORT=",
                "--entrypoint",
                "python",
                service,
                "-c",
                "import sys, coverage; sys.exit(0 if coverage.version_info >= (7, 4) else 1)",
            ],
            Duration::from_secs(300),
        )
        .await?;
    Ok(o.status.success())
}

/// One source file to compare: how it is named in messages, its path in the
/// container and the SHA-256 of the repo's copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceHash {
    pub name: String,
    pub container: String,
    pub sha256: String,
}

/// The files whose container copy differs from the repo or is missing,
/// as `(name, why)`.
pub fn compare_hashes(
    files: &[SourceHash],
    found: &BTreeMap<String, String>,
) -> Vec<(String, &'static str)> {
    files
        .iter()
        .filter_map(|f| match found.get(&f.container) {
            Some(h) if h.eq_ignore_ascii_case(&f.sha256) => None,
            Some(_) => Some((f.name.clone(), "differs")),
            None => Some((f.name.clone(), "missing")),
        })
        .collect()
}

/// Commands that print `sha256  path` lines when the image has no `sha256sum`.
pub fn hash_fallbacks(runtime: &str) -> Vec<&'static [&'static str]> {
    const NODE: &[&str] = &[
        "node",
        "-e",
        "const c=require('crypto'),f=require('fs');for(const p of process.argv.slice(1)){try{console.log(c.createHash('sha256').update(f.readFileSync(p)).digest('hex')+'  '+p)}catch(e){}}",
    ];
    const PY3: &[&str] = &[
        "python3",
        "-c",
        "import hashlib,sys\nfor p in sys.argv[1:]:\n    try:\n        print(hashlib.sha256(open(p,'rb').read()).hexdigest()+'  '+p)\n    except OSError:\n        pass",
    ];
    const PY: &[&str] = &[
        "python",
        "-c",
        "import hashlib,sys\nfor p in sys.argv[1:]:\n    try:\n        print(hashlib.sha256(open(p,'rb').read()).hexdigest()+'  '+p)\n    except OSError:\n        pass",
    ];
    match runtime {
        "node" => vec![NODE],
        "python" => vec![PY3, PY],
        _ => vec![NODE, PY3, PY],
    }
}

/// A Compose file the user named exists.
pub fn compose_file_problem(path: &Path) -> Option<String> {
    (!path.is_file()).then(|| format!("Compose file `{}` does not exist", path.display()))
}
