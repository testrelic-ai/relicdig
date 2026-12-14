// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Starter configs written by `relicdig init`.

use crate::{Format, ProviderKind, RunnerKind, Runtime};

/// A Git repository `init --from-git` picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StarterSource {
    pub name: String,
    pub provider: ProviderKind,
    /// Self-hosted only.
    pub host: Option<String>,
    pub repo: String,
    pub git_ref: Option<String>,
}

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
    /// `Playwright` (JavaScript or TypeScript) or `Dotnet` (C# tests).
    pub runner: RunnerKind,
    /// Named Git sources (empty: everything is in the config's folder).
    pub sources: Vec<StarterSource>,
    pub frontend_source: Option<String>,
    pub backend_source: Option<String>,
    pub e2e_source: Option<String>,
}

impl StarterSpec {
    /// A spec for local folders only.
    #[allow(clippy::too_many_arguments)]
    pub fn local(
        project: String,
        frontend_root: Option<String>,
        backend_root: Option<String>,
        runtime: Runtime,
        entry: Option<String>,
        start: Option<String>,
        e2e_root: String,
        runner: RunnerKind,
    ) -> StarterSpec {
        StarterSpec {
            project,
            frontend_root,
            backend_root,
            runtime,
            entry,
            start,
            routes: vec!["/api".into()],
            e2e_root,
            runner,
            sources: Vec::new(),
            frontend_source: None,
            backend_source: None,
            e2e_source: None,
        }
    }
}

fn yaml_git(s: &StarterSource) -> String {
    let mut parts = vec![format!("provider: {}", s.provider.as_str())];
    if let Some(h) = &s.host {
        parts.push(format!("host: {}", yaml_scalar(h)));
    }
    parts.push(format!("repo: {}", yaml_scalar(&s.repo)));
    if let Some(r) = &s.git_ref {
        parts.push(format!("ref: {}", yaml_scalar(r)));
    }
    format!("{{ git: {{ {} }} }}", parts.join(", "))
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
    o.push_str("# RelicDig config. Reference: docs/configuration.md\n");
    o.push_str("version: 1\n");
    o.push_str(&format!("project: {}\n", yaml_scalar(&s.project)));
    if !s.sources.is_empty() {
        o.push_str("\n# Git repositories, fetched into .relicdig/work/ (`relicdig sources sync`)\nsources:\n");
        for src in &s.sources {
            o.push_str(&format!("  {}: {}\n", src.name, yaml_git(src)));
        }
    }
    if let Some(fe) = &s.frontend_root {
        o.push_str("\nfrontend:\n");
        if let Some(src) = &s.frontend_source {
            o.push_str(&format!("  source: {src}\n"));
        }
        o.push_str(&format!("  root: {}\n", yaml_scalar(fe)));
        o.push_str("  mode: serve            # serve static files; use `proxy` for a dev server\n");
    }
    if let Some(be) = &s.backend_root {
        o.push_str("\nbackend:\n");
        if let Some(src) = &s.backend_source {
            o.push_str(&format!("  source: {src}\n"));
        }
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
        if s.runtime == Runtime::Dotnet {
            o.push_str("  # RelicDig starts the built app itself, so launchSettings.json does not apply.\n");
            o.push_str("  env: { ASPNETCORE_ENVIRONMENT: Development }\n");
        }
    }
    o.push_str("\ne2e:\n");
    if let Some(src) = &s.e2e_source {
        o.push_str(&format!("  source: {src}\n"));
    }
    o.push_str(&format!("  root: {}\n", yaml_scalar(&s.e2e_root)));
    if s.runner == RunnerKind::Dotnet {
        o.push_str("  runner: dotnet           # `dotnet test`, one test at a time\n");
    } else {
        o.push_str("  runner: playwright\n");
        o.push_str("  command: npx playwright test\n");
    }
    o.push_str(
        "  base_url_env: E2E_BASE_URL  # the suite must read its base URL from this variable\n",
    );
    o.push_str("\nrun: { workers: 1, mode: spawn, settle_ms: 300, max_settle_ms: 5000, test_timeout_s: 120 }\n");
    o.push_str("report: { out: .relicdig, formats: [html, json, lcov, cobertura, markdown] }\n");
    o
}

fn json(s: &StarterSpec) -> String {
    use serde_json::{Map, Value, json};
    let mut root = Map::new();
    root.insert("version".into(), json!(1));
    root.insert("project".into(), json!(s.project));
    if !s.sources.is_empty() {
        let mut sources = Map::new();
        for src in &s.sources {
            let mut g = Map::new();
            g.insert("provider".into(), json!(src.provider.as_str()));
            if let Some(h) = &src.host {
                g.insert("host".into(), json!(h));
            }
            g.insert("repo".into(), json!(src.repo));
            if let Some(r) = &src.git_ref {
                g.insert("ref".into(), json!(r));
            }
            sources.insert(src.name.clone(), json!({ "git": Value::Object(g) }));
        }
        root.insert("sources".into(), Value::Object(sources));
    }
    if let Some(fe) = &s.frontend_root {
        let mut f = Map::new();
        if let Some(src) = &s.frontend_source {
            f.insert("source".into(), json!(src));
        }
        f.insert("root".into(), json!(fe));
        f.insert("mode".into(), json!("serve"));
        root.insert("frontend".into(), Value::Object(f));
    }
    if let Some(be) = &s.backend_root {
        let mut b = Map::new();
        if let Some(src) = &s.backend_source {
            b.insert("source".into(), json!(src));
        }
        b.insert("root".into(), json!(be));
        b.insert("runtime".into(), json!(s.runtime.as_str()));
        if let Some(e) = &s.entry {
            b.insert("entry".into(), json!(e));
        }
        if let Some(st) = &s.start {
            b.insert("start".into(), json!(st));
        }
        b.insert("routes".into(), json!(s.routes));
        if s.runtime == Runtime::Dotnet {
            b.insert(
                "env".into(),
                json!({ "ASPNETCORE_ENVIRONMENT": "Development" }),
            );
        }
        root.insert("backend".into(), Value::Object(b));
    }
    let mut e2e = Map::new();
    if let Some(src) = &s.e2e_source {
        e2e.insert("source".into(), json!(src));
    }
    e2e.insert("root".into(), json!(s.e2e_root));
    if s.runner == RunnerKind::Dotnet {
        e2e.insert("runner".into(), json!("dotnet"));
    } else {
        e2e.insert("runner".into(), json!("playwright"));
        e2e.insert("command".into(), json!("npx playwright test"));
    }
    e2e.insert("base_url_env".into(), json!("E2E_BASE_URL"));
    root.insert("e2e".into(), Value::Object(e2e));
    root.insert(
        "run".into(),
        json!({ "workers": 1, "mode": "spawn", "settle_ms": 300, "max_settle_ms": 5000, "test_timeout_s": 120 }),
    );
    root.insert(
        "report".into(),
        json!({ "out": ".relicdig", "formats": ["html", "json", "lcov", "cobertura", "markdown"] }),
    );
    let mut out = serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default();
    out.push('\n');
    out
}

fn txt(s: &StarterSpec) -> String {
    let mut o = String::new();
    o.push_str("# RelicDig config. Reference: docs/configuration.md\n");
    o.push_str("version = 1\n");
    o.push_str(&format!("project = {}\n", s.project));
    for src in &s.sources {
        let n = &src.name;
        o.push_str(&format!(
            "sources.{n}.git.provider = {}\n",
            src.provider.as_str()
        ));
        if let Some(h) = &src.host {
            o.push_str(&format!("sources.{n}.git.host = {h}\n"));
        }
        o.push_str(&format!("sources.{n}.git.repo = {}\n", src.repo));
        if let Some(r) = &src.git_ref {
            o.push_str(&format!("sources.{n}.git.ref = {r}\n"));
        }
    }
    if let Some(fe) = &s.frontend_root {
        if let Some(src) = &s.frontend_source {
            o.push_str(&format!("frontend.source = {src}\n"));
        }
        o.push_str(&format!("frontend.root = {fe}\n"));
        o.push_str("frontend.mode = serve\n");
    }
    if let Some(be) = &s.backend_root {
        if let Some(src) = &s.backend_source {
            o.push_str(&format!("backend.source = {src}\n"));
        }
        o.push_str(&format!("backend.root = {be}\n"));
        o.push_str(&format!("backend.runtime = {}\n", s.runtime.as_str()));
        if let Some(e) = &s.entry {
            o.push_str(&format!("backend.entry = {e}\n"));
        }
        if let Some(st) = &s.start {
            o.push_str(&format!("backend.start = {st}\n"));
        }
        o.push_str(&format!("backend.routes = {}\n", s.routes.join(", ")));
        if s.runtime == Runtime::Dotnet {
            o.push_str("backend.env.ASPNETCORE_ENVIRONMENT = Development\n");
        }
    }
    if let Some(src) = &s.e2e_source {
        o.push_str(&format!("e2e.source = {src}\n"));
    }
    o.push_str(&format!("e2e.root = {}\n", s.e2e_root));
    if s.runner == RunnerKind::Dotnet {
        o.push_str("e2e.runner = dotnet\n");
    } else {
        o.push_str("e2e.runner = playwright\n");
        o.push_str("e2e.command = npx playwright test\n");
    }
    o.push_str("e2e.base_url_env = E2E_BASE_URL\n");
    o.push_str("run.workers = 1\nrun.mode = spawn\nrun.settle_ms = 300\nrun.max_settle_ms = 5000\nrun.test_timeout_s = 120\n");
    o.push_str("report.out = .relicdig\nreport.formats = html, json, lcov, cobertura, markdown\n");
    o
}
