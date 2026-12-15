// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `relicdig report`, and report writing shared with `run`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rd_config::ReportFormat;
use rd_model::Results;
use rd_report::html::{AiHint, HtmlInput, write_report};
use serde_json::json;

use crate::cli::{Global, ReportArgs, ReportFormatArg};
use crate::exit::Code;
use crate::output::Out;
use crate::project::Project;
use crate::store::{self, RunStore};

/// Source text of every file in the results, read from the sources' folders.
pub fn sources(results: &Results) -> (HashMap<String, String>, Vec<String>) {
    let mut out: HashMap<String, String> = HashMap::new();
    let mut missing = Vec::new();
    // A file in two tiers (two records) is read once.
    let mut read: HashMap<(&str, &str), &str> = HashMap::new();
    for f in &results.files {
        if let Some(id) = read.get(&(f.source.as_str(), f.path.as_str())) {
            if let Some(t) = out.get(*id).cloned() {
                out.insert(f.id.clone(), t);
            }
            continue;
        }
        read.insert((f.source.as_str(), f.path.as_str()), f.id.as_str());
        let dir = results
            .sources
            .iter()
            .find(|s| s.name == f.source)
            .and_then(|s| s.path.as_deref());
        let text = dir.and_then(|d| std::fs::read_to_string(Path::new(d).join(&f.path)).ok());
        match text {
            Some(t) => {
                if rd_model::sha256_hex(t.as_bytes()) != f.sha256 {
                    missing.push(format!(
                        "{} changed since the run; the report shows the current file",
                        f.path
                    ));
                }
                out.insert(f.id.clone(), t);
            }
            None => missing.push(format!(
                "{} is not readable; the report shows line numbers only",
                f.path
            )),
        }
    }
    (out, missing)
}

/// Build `formats` from `results` into the run folder. `base` makes LCOV and
/// Cobertura paths relative (the config folder).
pub fn write_all(
    store: &RunStore,
    results: &Results,
    formats: &[ReportFormat],
    base: Option<&Path>,
    redact_source: bool,
    ai: Option<&rd_config::AiSettings>,
    out: &Out,
) -> Result<Vec<(ReportFormat, PathBuf)>> {
    let mut written = Vec::new();
    for fmt in formats {
        let path = match fmt {
            ReportFormat::Json => {
                let p = store.dir.join("results.json");
                if !p.is_file() {
                    store.write_results(results)?;
                }
                p
            }
            ReportFormat::Html => {
                let dir = store.dir.join("report");
                let (src, problems) = if redact_source {
                    (HashMap::new(), Vec::new())
                } else {
                    sources(results)
                };
                for p in problems {
                    out.warn(&p);
                }
                let suggested = store.read_suggestions();
                // Written by `relicdig impact` for the report's Impact view.
                let impact: Option<serde_json::Value> =
                    std::fs::read(store.dir.join("impact.json"))
                        .ok()
                        .and_then(|b| serde_json::from_slice(&b).ok());
                write_report(
                    &dir,
                    &HtmlInput {
                        results,
                        sources: src,
                        redacted: redact_source,
                        impact,
                        suggestions: suggested.as_ref().map(|(s, _)| s),
                        prompt: suggested.as_ref().and_then(|(_, p)| p.as_deref()),
                        ai: ai.map(|a| AiHint {
                            provider: a.provider.as_str().into(),
                            model: a.model.clone(),
                        }),
                    },
                )
                .context("writing the HTML report")?;
                dir.join("index.html")
            }
            ReportFormat::Lcov => {
                let p = store.dir.join("lcov.info");
                std::fs::write(&p, rd_report::lcov::render(results, base))
                    .with_context(|| format!("cannot write {}", p.display()))?;
                p
            }
            ReportFormat::Cobertura => {
                let p = store.dir.join("cobertura.xml");
                let ts = time::OffsetDateTime::now_utc().unix_timestamp().max(0) as u64;
                std::fs::write(&p, rd_report::cobertura::render(results, base, ts))
                    .with_context(|| format!("cannot write {}", p.display()))?;
                p
            }
            ReportFormat::Markdown => {
                let p = store.dir.join("summary.md");
                let url = std::env::var("RELICDIG_REPORT_URL")
                    .ok()
                    .filter(|u| !u.is_empty());
                std::fs::write(&p, rd_report::markdown::render(results, url.as_deref()))
                    .with_context(|| format!("cannot write {}", p.display()))?;
                p
            }
        };
        out.event(
            "report_written",
            json!({ "format": fmt.as_str(), "path": path.display().to_string() }),
        );
        written.push((*fmt, path));
    }
    Ok(written)
}

/// Called by `run` once results.json exists.
pub fn after_run(
    project: &Project,
    store: &RunStore,
    results: &Results,
    redact: bool,
    no_report: bool,
    out: &Out,
) -> Result<Option<PathBuf>> {
    let formats: Vec<ReportFormat> = if no_report {
        vec![ReportFormat::Json]
    } else {
        project.cfg.report.formats.clone()
    };
    let written = write_all(
        store,
        results,
        &formats,
        Some(&project.cfg.dir),
        redact,
        project.cfg.ai.as_ref(),
        out,
    )?;
    for (fmt, path) in &written {
        if *fmt != ReportFormat::Json {
            out.detail(&format!("      {}: {}", fmt.as_str(), path.display()));
        }
    }
    Ok(written
        .iter()
        .find(|(f, _)| *f == ReportFormat::Html)
        .map(|(_, p)| p.clone()))
}

/// Open a file with the desktop's default handler.
pub fn open(path: &Path) {
    let p = path.display().to_string();
    let result = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/c", "start", "", &p])
            .spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(&p).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(&p).spawn()
    };
    if let Err(e) = result {
        tracing::warn!(error = %e, "could not open the report");
    }
}

fn to_format(f: ReportFormatArg) -> ReportFormat {
    match f {
        ReportFormatArg::Html => ReportFormat::Html,
        ReportFormatArg::Json => ReportFormat::Json,
        ReportFormatArg::Lcov => ReportFormat::Lcov,
        ReportFormatArg::Cobertura => ReportFormat::Cobertura,
        ReportFormatArg::Markdown => ReportFormat::Markdown,
    }
}

/// `relicdig report [--run ID|latest] [--format ...]`.
pub fn run(global: &Global, args: &ReportArgs, out: &Out) -> Result<Code> {
    // The config is optional here: a run folder is self-contained.
    let project = Project::load_optional(global)?;
    let cwd = std::env::current_dir()?;
    let out_dir = match (&global.run_dir, &project) {
        (Some(p), _) if p.is_absolute() => p.clone(),
        (Some(p), _) => cwd.join(p),
        (None, Some(pr)) => pr.out_dir.clone(),
        (None, None) => cwd.join(".relicdig"),
    };
    let id = store::resolve_run(&out_dir, &args.run)?;
    let store = RunStore::open(&out_dir, &id)?;
    let results = store.read_results()?;
    if !store.dir.join("results.json").is_file() {
        store.write_results(&results)?;
        out.warn(
            "results.json was missing (the run stopped early); rebuilt it from the per-test files",
        );
    }
    let mut formats: Vec<ReportFormat> = if args.format.is_empty() {
        project
            .as_ref()
            .map(|p| p.cfg.report.formats.clone())
            .unwrap_or_else(|| ReportFormat::ALL.to_vec())
    } else {
        args.format.iter().map(|f| to_format(*f)).collect()
    };
    formats.sort();
    formats.dedup();
    let base = project.as_ref().map(|p| p.cfg.dir.clone());
    let written = write_all(
        &store,
        &results,
        &formats,
        base.as_deref(),
        args.redact_source,
        project.as_ref().and_then(|p| p.cfg.ai.as_ref()),
        out,
    )?;
    if args.format.contains(&ReportFormatArg::Markdown) && !out.json {
        if let Some((_, p)) = written.iter().find(|(f, _)| *f == ReportFormat::Markdown) {
            print!("{}", std::fs::read_to_string(p)?);
        }
    }
    for (fmt, path) in &written {
        out.line(&format!("{:<9} {}", fmt.as_str(), path.display()));
    }
    out.result(&format!("{} (run {id})", rd_report::one_line(&results)));
    Ok(Code::Success)
}
