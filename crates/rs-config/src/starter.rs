// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! Starter configs written by `relicstratum init`.

use crate::{Format, Runtime};

/// What `init` learned about the project.
#[derive(Debug, Clone)]
pub struct StarterSpec {
    pub project: String,
    pub frontend_root: Option<String>,
    pub backend_root: Option<String>,
    pub runtime: Runtime,
    pub entry: Option<String>,
    pub start: Option<String>,
    pub routes: Vec<String>,
    pub e2e_root: String,
}

fn yaml_scalar(s: &str) -> String {
    let needs_quotes = s.is_empty()
        || s.contains(": ")
        || s.contains(" #")
        || s.starts_with([
            '&', '*', '!', '|', '>', '\'', '"', '%', '@', '`', '{', '[', '#', '-', '?', ':', ',',
        ])
        || s.ends_with(':')
        || matches!(
            s,
            "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "~"
        )
        || s.parse::<f64>().is_ok();
    if needs_quotes {
        serde_json::to_string(s).unwrap_or_default()
    } else {
        s.to_string()
    }
}

/// Render a starter config.
pub fn render(spec: &StarterSpec, format: Format) -> String {
    match format {
        Format::Yaml => yaml(spec),
        Format::Json => json(spec),
        Format::Txt => txt(spec),
    }
}

fn yaml(s: &StarterSpec) -> String {
    let mut o = String::new();
    o.push_str("# RelicStratum config. Reference: docs/configuration.md\n");
    o.push_str("version: 1\n");
    o.push_str(&format!("project: {}\n", yaml_scalar(&s.project)));
    if let Some(fe) = &s.frontend_root {
        o.push_str("\nfrontend:\n");
        o.push_str(&format!("  root: {}\n", yaml_scalar(fe)));
        o.push_str("  mode: serve            # serve static files; use `proxy` for a dev server\n");
    }
    if let Some(be) = &s.backend_root {
        o.push_str("\nbackend:\n");
        o.push_str(&format!("  root: {}\n", yaml_scalar(be)));
        o.push_str(&format!("  runtime: {}\n", s.runtime.as_str()));
        if let Some(e) = &s.entry {
            o.push_str(&format!("  entry: {}\n", yaml_scalar(e)));
        }
        if let Some(st) = &s.start {
            o.push_str(&format!("  start: {}\n", yaml_scalar(st)));
        }
        let routes: Vec<String> = s.routes.iter().map(|r| yaml_scalar(r)).collect();
        o.push_str(&format!("  routes: [{}]\n", routes.join(", ")));
    }
    o.push_str("\ne2e:\n");
    o.push_str(&format!("  root: {}\n", yaml_scalar(&s.e2e_root)));
    o.push_str("  runner: playwright\n");
    o.push_str("  command: npx playwright test\n");
    o.push_str(
        "  base_url_env: E2E_BASE_URL  # the suite must read its base URL from this variable\n",
    );
    o.push_str("\nrun: { workers: 1, mode: spawn, settle_ms: 300, max_settle_ms: 5000, test_timeout_s: 120 }\n");
    o.push_str(
        "report: { out: .relicstratum, formats: [html, json, lcov, cobertura, markdown] }\n",
    );
    o
}

fn json(s: &StarterSpec) -> String {
    use serde_json::{Map, Value, json};
    let mut root = Map::new();
    root.insert("version".into(), json!(1));
    root.insert("project".into(), json!(s.project));
    if let Some(fe) = &s.frontend_root {
        root.insert("frontend".into(), json!({ "root": fe, "mode": "serve" }));
    }
    if let Some(be) = &s.backend_root {
        let mut b = Map::new();
        b.insert("root".into(), json!(be));
        b.insert("runtime".into(), json!(s.runtime.as_str()));
        if let Some(e) = &s.entry {
            b.insert("entry".into(), json!(e));
        }
        if let Some(st) = &s.start {
            b.insert("start".into(), json!(st));
        }
        b.insert("routes".into(), json!(s.routes));
        root.insert("backend".into(), Value::Object(b));
    }
    root.insert(
        "e2e".into(),
        json!({ "root": s.e2e_root, "runner": "playwright", "command": "npx playwright test", "base_url_env": "E2E_BASE_URL" }),
    );
    root.insert(
        "run".into(),
        json!({ "workers": 1, "mode": "spawn", "settle_ms": 300, "max_settle_ms": 5000, "test_timeout_s": 120 }),
    );
    root.insert(
        "report".into(),
        json!({ "out": ".relicstratum", "formats": ["html", "json", "lcov", "cobertura", "markdown"] }),
    );
    let mut out = serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default();
    out.push('\n');
    out
}

fn txt(s: &StarterSpec) -> String {
    let mut o = String::new();
    o.push_str("# RelicStratum config. Reference: docs/configuration.md\n");
    o.push_str("version = 1\n");
    o.push_str(&format!("project = {}\n", s.project));
    if let Some(fe) = &s.frontend_root {
        o.push_str(&format!("frontend.root = {fe}\n"));
        o.push_str("frontend.mode = serve\n");
    }
    if let Some(be) = &s.backend_root {
        o.push_str(&format!("backend.root = {be}\n"));
        o.push_str(&format!("backend.runtime = {}\n", s.runtime.as_str()));
        if let Some(e) = &s.entry {
            o.push_str(&format!("backend.entry = {e}\n"));
        }
        if let Some(st) = &s.start {
            o.push_str(&format!("backend.start = {st}\n"));
        }
        o.push_str(&format!("backend.routes = {}\n", s.routes.join(", ")));
    }
    o.push_str(&format!("e2e.root = {}\n", s.e2e_root));
    o.push_str("e2e.runner = playwright\n");
    o.push_str("e2e.command = npx playwright test\n");
    o.push_str("e2e.base_url_env = E2E_BASE_URL\n");
    o.push_str("run.workers = 1\nrun.mode = spawn\nrun.settle_ms = 300\nrun.max_settle_ms = 5000\nrun.test_timeout_s = 120\n");
    o.push_str(
        "report.out = .relicstratum\nreport.formats = html, json, lcov, cobertura, markdown\n",
    );
    o
}
