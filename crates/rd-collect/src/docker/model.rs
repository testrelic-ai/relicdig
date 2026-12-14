// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The parts of `docker compose config --format json` RelicDig needs: the
//! services, their bind mounts, working folders, environment and ports.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value;

/// The merged Compose model of the user's files.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ComposeModel {
    pub services: BTreeMap<String, Service>,
}

/// One bind mount: a host folder or file seen at a container path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bind {
    pub source: PathBuf,
    pub target: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Service {
    pub image: Option<String>,
    /// Absolute build context, when the service is built.
    pub build_context: Option<PathBuf>,
    pub working_dir: Option<String>,
    /// `None` values are passed through from the caller's environment.
    pub environment: BTreeMap<String, Option<String>>,
    pub binds: Vec<Bind>,
    /// The user's files publish ports for it.
    pub has_ports: bool,
    pub container_name: Option<String>,
    pub network_mode: Option<String>,
    /// `deploy.replicas` or `scale`.
    pub replicas: Option<u64>,
}

impl Service {
    pub fn is_built(&self) -> bool {
        self.build_context.is_some()
    }

    /// An environment value the user's files set (empty for pass-through).
    pub fn env(&self, key: &str) -> Option<&str> {
        self.environment
            .get(key)
            .map(|v| v.as_deref().unwrap_or_default())
    }
}

fn string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn number(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn environment(v: &Value) -> BTreeMap<String, Option<String>> {
    let mut out = BTreeMap::new();
    match v {
        Value::Object(map) => {
            for (k, v) in map {
                out.insert(k.clone(), string(v));
            }
        }
        // `KEY=value` or `KEY` (older outputs and podman-compose).
        Value::Array(items) => {
            for item in items.iter().filter_map(Value::as_str) {
                match item.split_once('=') {
                    Some((k, v)) => out.insert(k.to_string(), Some(v.to_string())),
                    None => out.insert(item.to_string(), None),
                };
            }
        }
        _ => {}
    }
    out
}

fn service(v: &Value) -> Service {
    let build_context = match &v["build"] {
        Value::String(s) => Some(PathBuf::from(s)),
        Value::Object(b) => b.get("context").and_then(Value::as_str).map(PathBuf::from),
        _ => None,
    };
    let binds = v["volumes"]
        .as_array()
        .map(|vols| {
            vols.iter()
                .filter(|m| m["type"].as_str() == Some("bind"))
                .filter_map(|m| {
                    Some(Bind {
                        source: PathBuf::from(m["source"].as_str()?),
                        target: m["target"].as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let replicas = number(&v["deploy"]["replicas"]).or_else(|| number(&v["scale"]));
    Service {
        image: v["image"].as_str().map(String::from),
        build_context,
        working_dir: v["working_dir"].as_str().map(String::from),
        environment: environment(&v["environment"]),
        binds,
        has_ports: v["ports"].as_array().is_some_and(|p| !p.is_empty()),
        container_name: v["container_name"].as_str().map(String::from),
        network_mode: v["network_mode"].as_str().map(String::from),
        replicas,
    }
}

/// Parse the output of `docker compose config --format json`.
pub fn parse(text: &str) -> Result<ComposeModel, String> {
    let v: Value = serde_json::from_str(text.trim())
        .map_err(|e| format!("the Compose model is not JSON: {e}"))?;
    let services = v["services"]
        .as_object()
        .ok_or_else(|| "the Compose model has no `services`".to_string())?;
    Ok(ComposeModel {
        services: services
            .iter()
            .map(|(name, s)| (name.clone(), service(s)))
            .collect(),
    })
}

/// The host port in the output of `docker compose port <service> <port>`,
/// such as `127.0.0.1:49153`. `Ok(None)` while nothing is published; an error
/// when the port is published beyond the loopback interface.
pub fn parse_published(output: &str) -> Result<Option<u16>, String> {
    let Some(line) = output.lines().map(str::trim).find(|l| !l.is_empty()) else {
        return Ok(None);
    };
    let Some((host, port)) = line.rsplit_once(':') else {
        return Ok(None);
    };
    let port: u16 = port
        .trim()
        .parse()
        .map_err(|_| format!("unexpected port `{line}`"))?;
    if port == 0 {
        return Ok(None);
    }
    let host = host.trim_start_matches('[').trim_end_matches(']');
    match host {
        "127.0.0.1" | "::1" | "localhost" => Ok(Some(port)),
        _ => Err(format!(
            "it is published on {line}, not on 127.0.0.1; RelicDig only connects to ports bound to the loopback interface"
        )),
    }
}

/// Container state from `docker inspect --format '{{json .State}}'`.
pub fn parse_state(text: &str) -> Option<crate::docker::ContainerState> {
    let v: Value = serde_json::from_str(text.trim()).ok()?;
    Some(crate::docker::ContainerState {
        running: v["Running"].as_bool().unwrap_or(false),
        status: v["Status"].as_str().unwrap_or_default().to_string(),
        exit_code: v["ExitCode"].as_i64().unwrap_or(0),
        started_at: v["StartedAt"].as_str().unwrap_or_default().to_string(),
    })
}

/// `2.29.7`, `v2.29.7-desktop.1` -> `(2, 29, 7)`.
pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let t = text.trim().trim_start_matches('v');
    let core = t.split(['-', '+', ' ']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((
        it.next()??,
        it.next().flatten().unwrap_or(0),
        it.next().flatten().unwrap_or(0),
    ))
}

/// Lines `<sha256>  <path>` from `sha256sum` (or the fallbacks), as path -> hash.
pub fn parse_hashes(output: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in output.lines() {
        let line = line.trim_end();
        if line.len() < 66 || !line.is_char_boundary(64) {
            continue;
        }
        let (hash, rest) = line.split_at(64);
        if !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        // `hash  path` (text mode) or `hash *path` (binary mode).
        let path = rest
            .strip_prefix("  ")
            .or_else(|| rest.strip_prefix(" *"))
            .unwrap_or(rest.trim_start());
        out.insert(path.to_string(), hash.to_ascii_lowercase());
    }
    out
}
