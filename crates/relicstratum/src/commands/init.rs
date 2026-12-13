// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! `relicstratum init`: write a starter config.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rs_config::Format;
use rs_config::starter::{StarterSpec, render};
use serde_json::json;

use crate::cli::{ConfigFormat, Global, InitArgs};
use crate::exit::{Code, fail, not_yet};
use crate::output::Out;

fn rel(cwd: &Path, p: &Path) -> String {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    };
    rs_scan::walk::rel_path(cwd, &rs_config::normalize(&abs))
}

fn first_dir(cwd: &Path, candidates: &[&str]) -> Option<String> {
    candidates
        .iter()
        .find(|c| cwd.join(c).is_dir())
        .map(|c| c.to_string())
}

fn has_ext(dir: &Path, ext: &str) -> bool {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .any(|e| e.path().extension().is_some_and(|x| x == ext))
        })
        .unwrap_or(false)
}

pub fn run(global: &Global, args: &InitArgs, out: &Out) -> Result<Code> {
    if args.from_git {
        return Err(not_yet("`init --from-git`", "M6 (cloud Git)"));
    }
    let cwd = std::env::current_dir().context("cannot read the current folder")?;
    let format = match args.format {
        ConfigFormat::Yaml => Format::Yaml,
        ConfigFormat::Json => Format::Json,
        ConfigFormat::Txt => Format::Txt,
    };
    let target: PathBuf = match &global.config {
        Some(p) => cwd.join(p),
        None => cwd.join(format!("relicstratum.{}", format.as_str())),
    };
    if !args.force {
        if let Some(existing) = rs_config::find_config(&cwd)
            .filter(|_| global.config.is_none())
            .or_else(|| target.is_file().then(|| target.clone()))
        {
            return Err(fail(
                Code::Usage,
                format!(
                    "{} already exists; pass --force to overwrite it",
                    existing.display()
                ),
            ));
        }
    }

    let fe = args.fe.as_ref().map(|p| rel(&cwd, p)).or_else(|| {
        first_dir(
            &cwd,
            &[
                "frontend/src",
                "frontend",
                "web/src",
                "client/src",
                "app/src",
                "src",
                "public",
            ],
        )
    });
    let be = args.be.as_ref().map(|p| rel(&cwd, p)).or_else(|| {
        first_dir(
            &cwd,
            &[
                "backend/src",
                "backend",
                "server/src",
                "server",
                "api/src",
                "api",
            ],
        )
    });
    let tests = args
        .tests
        .as_ref()
        .map(|p| rel(&cwd, p))
        .or_else(|| first_dir(&cwd, &["tests/e2e", "e2e", "tests", "playwright"]))
        .unwrap_or_else(|| "tests".into());

    let mut runtime = rs_config::Runtime::Node;
    let mut entry = None;
    let mut start = None;
    if let Some(be) = &be {
        let dir = cwd.join(be);
        if has_ext(&dir, "py")
            || dir.join("main.py").is_file()
            || dir.join("app").is_dir() && has_ext(&dir.join("app"), "py")
        {
            runtime = rs_config::Runtime::Python;
            start = Some("uvicorn main:app --port ${PORT} --workers 1".to_string());
        } else {
            let js = [
                "server.js",
                "index.js",
                "app.js",
                "main.js",
                "server.mjs",
                "index.mjs",
            ];
            let ts = ["server.ts", "index.ts", "app.ts", "main.ts"];
            if let Some(f) = js.iter().find(|f| dir.join(f).is_file()) {
                entry = Some(format!("{be}/{f}"));
            } else if let Some(f) = ts.iter().find(|f| dir.join(f).is_file()) {
                start = Some(format!("npx tsx {be}/{f}"));
            } else {
                entry = Some(format!("{be}/server.js"));
            }
        }
    }

    let project = cwd
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".into());
    let spec = StarterSpec {
        project,
        frontend_root: fe.clone(),
        backend_root: be.clone(),
        runtime,
        entry,
        start,
        routes: vec!["/api".into()],
        e2e_root: tests.clone(),
    };
    let text = render(&spec, format);
    std::fs::write(&target, &text).with_context(|| format!("cannot write {}", target.display()))?;

    out.event(
        "config_written",
        json!({ "path": target.display().to_string(), "format": format.as_str() }),
    );
    out.result(&format!("Wrote {}", target.display()));
    out.line(&format!(
        "  frontend: {}\n  backend:  {}\n  e2e:      {}",
        fe.as_deref()
            .unwrap_or("(none found; add a `frontend` section)"),
        be.as_deref()
            .unwrap_or("(none found; add a `backend` section)"),
        tests
    ));
    out.line("Next: check the paths, make your suite read its base URL from E2E_BASE_URL, then run `relicstratum scan`.");
    Ok(Code::Success)
}
