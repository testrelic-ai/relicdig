// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! RelicDig's Compose override, `runs/<id>/compose.w<N>.override.yml`.
//!
//! Compose merges it over the user's files: it publishes the app and
//! collector ports on `127.0.0.1` only, mounts the agents read-only at
//! `/relicdig`, and sets the agents' environment. The user's files are never
//! changed.

use std::path::PathBuf;

/// An environment value in the override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvValue {
    /// A plain value; `$` is escaped so Compose does not interpolate it.
    Literal(String),
    /// Written as is: a `${VAR}` reference Compose fills in at `up`.
    Reference(String),
}

/// What the override sets for one service.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceOverride {
    pub name: String,
    /// The image name for a service the user's files build without naming it.
    pub image: Option<String>,
    /// Container ports to publish as `127.0.0.1::<port>` (random host port).
    pub publish: Vec<u16>,
    /// The user's files publish ports for this service: RelicDig's list
    /// replaces theirs (`!override`), or removes them (`!reset`) when empty.
    pub replace_ports: bool,
    /// Drop a fixed `container_name`, which would collide between workers.
    pub reset_container_name: bool,
    /// Host folder of the agents, mounted read-only at `/relicdig`.
    pub agents: Option<PathBuf>,
    pub environment: Vec<(String, EnvValue)>,
    pub extra_hosts: Vec<String>,
}

impl ServiceOverride {
    fn is_empty(&self) -> bool {
        self.image.is_none()
            && self.publish.is_empty()
            && !self.replace_ports
            && !self.reset_container_name
            && self.agents.is_none()
            && self.environment.is_empty()
            && self.extra_hosts.is_empty()
    }
}

/// A whole override file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Override {
    /// Comment lines at the top.
    pub comment: Vec<String>,
    pub services: Vec<ServiceOverride>,
}

/// A double-quoted YAML scalar (JSON string syntax is valid YAML).
fn quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// A literal for Compose: `$` doubled so it is not interpolated.
fn literal(s: &str) -> String {
    quote(&s.replace('$', "$$"))
}

impl Override {
    pub fn render(&self) -> String {
        let mut y = String::new();
        for c in &self.comment {
            y.push_str(&format!("# {c}\n"));
        }
        if self.services.iter().all(ServiceOverride::is_empty) {
            y.push_str("services: {}\n");
            return y;
        }
        y.push_str("services:\n");
        for s in self.services.iter().filter(|s| !s.is_empty()) {
            y.push_str(&format!("  {}:\n", quote(&s.name)));
            if let Some(image) = &s.image {
                y.push_str(&format!("    image: {}\n", literal(image)));
            }
            if s.reset_container_name {
                y.push_str("    container_name: !reset \"\"\n");
            }
            if s.publish.is_empty() {
                if s.replace_ports {
                    y.push_str("    ports: !reset []\n");
                }
            } else {
                y.push_str(if s.replace_ports {
                    "    ports: !override\n"
                } else {
                    "    ports:\n"
                });
                for p in &s.publish {
                    y.push_str(&format!("      - \"127.0.0.1::{p}\"\n"));
                }
            }
            if let Some(agents) = &s.agents {
                y.push_str("    volumes:\n");
                y.push_str("      - type: bind\n");
                y.push_str(&format!(
                    "        source: {}\n",
                    literal(&agents.display().to_string())
                ));
                y.push_str(&format!("        target: {}\n", super::AGENTS_MOUNT));
                y.push_str("        read_only: true\n");
            }
            if !s.environment.is_empty() {
                y.push_str("    environment:\n");
                for (k, v) in &s.environment {
                    let v = match v {
                        EnvValue::Literal(l) => literal(l),
                        EnvValue::Reference(r) => quote(r),
                    };
                    y.push_str(&format!("      {}: {v}\n", quote(k)));
                }
            }
            if !s.extra_hosts.is_empty() {
                y.push_str("    extra_hosts:\n");
                for h in &s.extra_hosts {
                    y.push_str(&format!("      - {}\n", literal(h)));
                }
            }
        }
        y
    }
}
