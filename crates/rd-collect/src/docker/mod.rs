// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Backends in Docker Compose services (docs/decisions/0014-docker-stacks.md).
//!
//! RelicDig layers its own Compose override over the user's files and starts
//! one Compose project per worker. The collectors here attach to a container
//! instead of starting a process: the Node inspector and the Python agent
//! listen on `0.0.0.0` inside the container, so Docker can forward them, and
//! Compose publishes them on a random `127.0.0.1` port of the host.
//!
//! Everything goes through the `docker compose` (or `podman compose`)
//! command line; its JSON output is read with `serde_json`.

pub mod attach;
pub mod checks;
pub mod compose;
pub mod model;
pub mod overrides;
pub mod pathmap;
pub mod relay;

pub use attach::{ContainerState, DockerNodeCollector, DockerPythonCollector, Engine, Target};
pub use compose::{Cli, Compose, ComposeEngine};
pub use model::{ComposeModel, Service};
pub use pathmap::PathMap;
pub use relay::Relay;

/// Port the Node inspector listens on inside a container.
pub const INSPECT_PORT: u16 = 9229;
/// Port the Python agent listens on inside a container.
pub const AGENT_PORT: u16 = 9339;
/// Where the agents folder is mounted inside containers, read-only.
pub const AGENTS_MOUNT: &str = "/relicdig";
/// Compose variable that carries the Python agent's token, so the token is
/// never written into the override file.
pub const TOKEN_VAR: &str = "RELICDIG_DOCKER_TOKEN";

/// A Compose project name: lower case letters, digits, `-` and `_`.
pub fn slug(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    while out.contains("--") {
        out = out.replace("--", "-");
    }
    let out = out.trim_matches(|c| c == '-' || c == '_').to_string();
    if out.is_empty() { "x".into() } else { out }
}

#[cfg(test)]
mod tests;
