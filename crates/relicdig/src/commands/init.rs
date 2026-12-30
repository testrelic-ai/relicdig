// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `relicdig init`: write a starter config.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rd_config::Format;
use rd_config::starter::{StarterSpec, render};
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
    rd_scan::walk::rel_path(cwd, &rd_config::normalize(&abs))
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

/// `.csproj` files in `dir` and one folder below it, sorted.
fn csprojs(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut look = |d: &Path| {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("csproj"))
                {
                    out.push(p);
                }
            }
        }
    };
    look(dir);
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if e.path().is_dir()
                && !matches!(name.as_ref(), "bin" | "obj" | "node_modules" | ".git")
            {
                look(&e.path());
            }
        }
    }
    out.sort();
    out
}

fn is_test_project(p: &Path) -> bool {
    let name = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let text = std::fs::read_to_string(p).unwrap_or_default();
    name.contains("test")
        || text.contains("Microsoft.NET.Test.Sdk")
        || text.contains("Microsoft.Playwright")
}

/// The app project in `dir`: an ASP.NET Core project first, never a test project.
fn app_csproj(dir: &Path) -> Option<PathBuf> {
    let apps: Vec<PathBuf> = csprojs(dir)
        .into_iter()
        .filter(|p| !is_test_project(p))
        .collect();
    apps.iter()
        .find(|p| std::fs::read_to_string(p).is_ok_and(|t| t.contains("Microsoft.NET.Sdk.Web")))
        .or_else(|| apps.first())
        .cloned()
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
        None => cwd.join(format!("relicdig.{}", format.as_str())),
    };
    if !args.force {
        if let Some(existing) = rd_config::find_config(&cwd)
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
    let be = be.or_else(|| cwd.join("app/main.py").is_file().then(|| "app".to_owned()));
    // A .NET repository often keeps the app under src/<Name>/.
    let be = be.or_else(|| {
        let app = app_csproj(&cwd.join("src"))?;
        Some(rel(&cwd, app.parent()?))
    });
    // A frontend guess that holds the backend is the backend's own folder.
    let fe = fe.filter(|f| {
        be.as_deref()
            .is_none_or(|b| b != f && !b.starts_with(&format!("{f}/")))
    });
    let mut tests = args
        .tests
        .as_ref()
        .map(|p| rel(&cwd, p))
        .or_else(|| first_dir(&cwd, &["tests/e2e", "e2e", "tests", "playwright"]))
        .unwrap_or_else(|| "tests".into());
    // C# tests: `runner: dotnet`, rooted at the test project's folder.
    let mut runner = rd_config::RunnerKind::Playwright;
    if let Some(p) = csprojs(&cwd.join(&tests))
        .into_iter()
        .find(|p| is_test_project(p))
    {
        runner = rd_config::RunnerKind::Dotnet;
        if let Some(dir) = p.parent() {
            tests = rel(&cwd, dir);
        }
    }

    let mut runtime = rd_config::Runtime::Node;
    let mut entry = None;
    let mut start = None;
    if let Some(be) = &be {
        let dir = cwd.join(be);
        if let Some(p) = app_csproj(&dir) {
            runtime = rd_config::Runtime::Dotnet;
            entry = Some(rel(&cwd, &p));
        } else if has_ext(&dir, "py")
            || dir.join("main.py").is_file()
            || dir.join("app").is_dir() && has_ext(&dir.join("app"), "py")
        {
            runtime = rd_config::Runtime::Python;
            // The backend command runs from the project root. Only interpolate
            // module components that are safe in the shell command.
            let module = ["main.py", "app/main.py"]
                .into_iter()
                .find(|file| dir.join(file).is_file())
                .map(|file| rel(&cwd, &dir.join(file)))
                .filter(|path| {
                    path.trim_end_matches(".py").split('/').all(|part| {
                        !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '_')
                    })
                })
                .map(|path| path.trim_end_matches(".py").replace('/', "."))
                .unwrap_or_else(|| "main".into());
            start = Some(format!(
                "python -m uvicorn {module}:app --port ${{PORT}} --workers 1"
            ));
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
        runner,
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
    out.line("Next: check the paths, make your suite read its base URL from E2E_BASE_URL, then run `relicdig scan`.");
    Ok(Code::Success)
}
