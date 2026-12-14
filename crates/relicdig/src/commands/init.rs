// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `relicdig init`: write a starter config.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rd_config::Format;
use rd_config::starter::{StarterSpec, render};
use serde_json::json;

use crate::cli::{ConfigFormat, Global, InitArgs};
use crate::exit::{Code, fail};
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

/// What `init` guessed about one folder.
struct Guess {
    fe: Option<String>,
    be: Option<String>,
    tests: String,
    runner: rd_config::RunnerKind,
    runtime: rd_config::Runtime,
    entry: Option<String>,
    start: Option<String>,
}

pub async fn run(global: &Global, args: &InitArgs, out: &Out) -> Result<Code> {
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
    if args.from_git {
        return from_git::run(global, &cwd, &target, format, out).await;
    }

    let g = guess(&cwd, args);
    let (fe, be, tests) = (g.fe.clone(), g.be.clone(), g.tests.clone());
    let project = cwd
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".into());
    let spec = StarterSpec::local(
        project, g.fe, g.be, g.runtime, g.entry, g.start, g.tests, g.runner,
    );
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

/// Guess the frontend, backend and test folders in `cwd` (flags win).
fn guess(cwd: &Path, args: &InitArgs) -> Guess {
    let fe = args.fe.as_ref().map(|p| rel(cwd, p)).or_else(|| {
        first_dir(
            cwd,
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
    let be = args.be.as_ref().map(|p| rel(cwd, p)).or_else(|| {
        first_dir(
            cwd,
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
    // A .NET repository often keeps the app under src/<Name>/.
    let be = be.or_else(|| {
        let app = app_csproj(&cwd.join("src"))?;
        Some(rel(cwd, app.parent()?))
    });
    // A frontend guess that holds the backend is the backend's own folder.
    let fe = fe.filter(|f| {
        be.as_deref()
            .is_none_or(|b| b != f && !b.starts_with(&format!("{f}/")))
    });
    let mut tests = args
        .tests
        .as_ref()
        .map(|p| rel(cwd, p))
        .or_else(|| first_dir(cwd, &["tests/e2e", "e2e", "tests", "playwright"]))
        .unwrap_or_else(|| "tests".into());
    // C# tests: `runner: dotnet`, rooted at the test project's folder.
    let mut runner = rd_config::RunnerKind::Playwright;
    if let Some(p) = csprojs(&cwd.join(&tests))
        .into_iter()
        .find(|p| is_test_project(p))
    {
        runner = rd_config::RunnerKind::Dotnet;
        if let Some(dir) = p.parent() {
            tests = rel(cwd, dir);
        }
    }

    let mut runtime = rd_config::Runtime::Node;
    let mut entry = None;
    let mut start = None;
    if let Some(be) = &be {
        let dir = cwd.join(be);
        if let Some(p) = app_csproj(&dir) {
            runtime = rd_config::Runtime::Dotnet;
            entry = Some(rel(cwd, &p));
        } else if has_ext(&dir, "py")
            || dir.join("main.py").is_file()
            || dir.join("app").is_dir() && has_ext(&dir.join("app"), "py")
        {
            runtime = rd_config::Runtime::Python;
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

    Guess {
        fe,
        be,
        tests,
        runner,
        runtime,
        entry,
        start,
    }
}

/// `init --from-git`: pick a repository per role from a logged-in provider.
mod from_git {
    use std::io::{BufRead, IsTerminal, Write};
    use std::path::{Path, PathBuf};

    use anyhow::{Context, Result};
    use rd_config::Format;
    use rd_config::starter::{StarterSource, StarterSpec, render};
    use rd_git::creds::from_environment;
    use rd_git::{ProviderKind, RepoRef, RepoScope};
    use serde_json::json;

    use crate::cli::{Global, InitArgs};
    use crate::exit::{Code, fail};
    use crate::gitsrc::{self, lookup};
    use crate::output::Out;

    fn ask(prompt: &str) -> Result<String> {
        let mut err = std::io::stderr().lock();
        let _ = write!(err, "{prompt}");
        let _ = err.flush();
        drop(err);
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .context("cannot read the answer")?;
        Ok(line.trim().to_string())
    }

    /// A number from 1 to `max`, or `None` for Enter when `optional`.
    fn pick(prompt: &str, max: usize, optional: bool) -> Result<Option<usize>> {
        loop {
            let a = ask(prompt)?;
            if a.is_empty() && optional {
                return Ok(None);
            }
            match a.parse::<usize>() {
                Ok(n) if (1..=max).contains(&n) => return Ok(Some(n - 1)),
                _ => eprintln!(
                    "  type a number from 1 to {max}{}",
                    if optional {
                        ", or press Enter to skip"
                    } else {
                        ""
                    }
                ),
            }
        }
    }

    /// A source name from a repository's last path segment.
    fn source_name(repo: &str, taken: &[StarterSource]) -> String {
        let base: String = repo
            .rsplit('/')
            .next()
            .unwrap_or("repo")
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let base = if base.is_empty() {
            "repo".to_string()
        } else {
            base
        };
        let mut name = base.clone();
        let mut i = 2;
        while taken.iter().any(|s| s.name == name) || name == rd_config::IMPLICIT_SOURCE {
            name = format!("{base}-{i}");
            i += 1;
        }
        name
    }

    pub async fn run(
        global: &Global,
        cwd: &Path,
        target: &Path,
        format: Format,
        out: &Out,
    ) -> Result<Code> {
        if !std::io::stdin().is_terminal() || out.json {
            return Err(fail(
                Code::Usage,
                "`init --from-git` asks which repository to use for each role, so it needs a terminal.\n  fix: run it in a terminal, or write the `sources` block yourself (docs/configuration.md)",
            ));
        }
        let store = gitsrc::store()?;
        let mut logins: Vec<(ProviderKind, String, String)> = Vec::new();
        for kind in ProviderKind::ALL {
            if let Some(c) = from_environment(kind, kind.default_host(), &lookup) {
                if c.can_call_api() {
                    logins.push((kind, kind.default_host().into(), c.origin.to_string()));
                }
            }
        }
        for a in store.accounts()? {
            if !logins
                .iter()
                .any(|(k, h, _)| *k == a.provider && *h == a.host)
            {
                logins.push((a.provider, a.host.clone(), a.login.clone()));
            }
        }
        if logins.is_empty() {
            return Err(fail(
                Code::Environment,
                "no Git provider is logged in.\n  fix: run `relicdig auth login github` (or gitlab, bitbucket, azure), or set RELICDIG_<PROVIDER>_TOKEN",
            ));
        }
        let (kind, host) = if logins.len() == 1 {
            (logins[0].0, logins[0].1.clone())
        } else {
            for (i, (k, h, who)) in logins.iter().enumerate() {
                eprintln!("  {:>2}. {} on {h} ({who})", i + 1, k.display_name());
            }
            let i = pick("Provider: ", logins.len(), false)?.unwrap_or(0);
            (logins[i].0, logins[i].1.clone())
        };
        let custom = (host != kind.default_host()).then_some(host.clone());
        let client = gitsrc::client(kind, custom.as_deref())?;
        let cred = gitsrc::credential(&store, client.as_ref())
            .await?
            .ok_or_else(|| rd_git::Error::NoCredential {
                kind,
                host: host.clone(),
            })?;
        let repos: Vec<RepoRef> = client.list_repos(&cred, &RepoScope::Mine).await?;
        if repos.is_empty() {
            return Err(fail(
                Code::Environment,
                format!(
                    "this {} credential can read no repositories on {host}",
                    kind.display_name()
                ),
            ));
        }
        eprintln!("Repositories on {host}:");
        for (i, r) in repos.iter().enumerate() {
            eprintln!("  {:>3}. {}", i + 1, r.full_name);
        }
        let fe = pick(
            "Frontend repository (number, Enter for none): ",
            repos.len(),
            true,
        )?;
        let be = pick(
            "Backend repository (number, Enter for none): ",
            repos.len(),
            true,
        )?;
        let e2e = pick("End-to-end tests repository (number): ", repos.len(), false)?.unwrap_or(0);

        let mut sources: Vec<StarterSource> = Vec::new();
        let mut source_of = |i: usize| -> String {
            let r = &repos[i];
            if let Some(s) = sources.iter().find(|s| s.repo == r.full_name) {
                return s.name.clone();
            }
            let name = source_name(&r.full_name, &sources);
            sources.push(StarterSource {
                name: name.clone(),
                provider: crate::gitsrc::config_kind(kind),
                host: custom.clone(),
                repo: r.full_name.clone(),
                git_ref: r.default_branch.clone(),
            });
            name
        };
        let fe_source = fe.map(&mut source_of);
        let be_source = be.map(&mut source_of);
        let e2e_source = source_of(e2e);

        let project_name = cwd
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "project".into());
        let mut spec = StarterSpec {
            sources,
            frontend_source: fe_source.clone(),
            backend_source: be_source.clone(),
            e2e_source: Some(e2e_source.clone()),
            ..StarterSpec::local(
                project_name,
                fe_source.as_ref().map(|_| "src".to_string()),
                be_source.as_ref().map(|_| "src".to_string()),
                rd_config::Runtime::Node,
                be_source.as_ref().map(|_| "src/server.js".to_string()),
                None,
                "tests".into(),
                rd_config::RunnerKind::Playwright,
            )
        };
        std::fs::write(target, render(&spec, format))
            .with_context(|| format!("cannot write {}", target.display()))?;

        // Fetch the picked repositories and guess the folders in each.
        eprintln!("Fetching the repositories to find their folders…");
        let fetched = match rd_config::load(Some(target), cwd, &lookup) {
            Ok(cfg) => {
                let out_dir = match &global.run_dir {
                    Some(p) if p.is_absolute() => p.clone(),
                    Some(p) => cwd.join(p),
                    None => cfg.out_dir(),
                };
                gitsrc::sync_sources(&cfg, &out_dir, &Default::default(), out).await
            }
            Err(e) => Err(e.into()),
        };
        match fetched {
            Ok(dirs) => {
                let dir = |name: &Option<String>| -> Option<PathBuf> {
                    name.as_ref().and_then(|n| dirs.get(n)).map(|r| r.dir.clone())
                };
                let none = InitArgs {
                    format: crate::cli::ConfigFormat::Yaml,
                    fe: None,
                    be: None,
                    tests: None,
                    from_git: true,
                    force: true,
                };
                if let Some(d) = dir(&spec.frontend_source) {
                    let g = super::guess(&d, &none);
                    spec.frontend_root = Some(g.fe.unwrap_or_else(|| ".".into()));
                }
                if let Some(d) = dir(&spec.backend_source) {
                    let g = super::guess(&d, &none);
                    spec.backend_root = Some(g.be.unwrap_or_else(|| ".".into()));
                    spec.runtime = g.runtime;
                    spec.entry = g.entry;
                    spec.start = g.start;
                }
                if let Some(d) = dir(&spec.e2e_source) {
                    let g = super::guess(&d, &none);
                    spec.e2e_root = g.tests;
                    spec.runner = g.runner;
                }
                std::fs::write(target, render(&spec, format))
                    .with_context(|| format!("cannot write {}", target.display()))?;
            }
            Err(e) => out.warn(&format!(
                "could not fetch the repositories to guess their folders ({e:#}); the config uses `src` and `tests`"
            )),
        }
        out.event(
            "config_written",
            json!({ "path": target.display().to_string(), "format": format.as_str(), "sources": spec.sources.iter().map(|s| s.repo.clone()).collect::<Vec<_>>() }),
        );
        out.result(&format!("Wrote {}", target.display()));
        let line = |role: &str, src: &Option<String>, root: &Option<String>| match (src, root) {
            (Some(s), Some(r)) => format!("  {role} {s}: {r}"),
            _ => format!("  {role} (none)"),
        };
        out.line(&line(
            "frontend:",
            &spec.frontend_source,
            &spec.frontend_root,
        ));
        out.line(&line("backend: ", &spec.backend_source, &spec.backend_root));
        out.line(&line(
            "e2e:     ",
            &spec.e2e_source,
            &Some(spec.e2e_root.clone()),
        ));
        out.line("Next: check the folders and the start command, make your suite read its base URL from E2E_BASE_URL, then run `relicdig scan`.");
        Ok(Code::Success)
    }
}
