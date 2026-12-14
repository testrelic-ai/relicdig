// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `relicdig impact`: the tests whose recorded coverage touches the blocks
//! changed between two refs (or a ref and the working tree).

use std::path::Path;

use anyhow::{Context, Result};
use rd_model::Results;
use rd_publish::impact::{self, Impact};
use serde_json::json;

use crate::cli::{Global, ImpactArgs, ImpactPrint};
use crate::exit::{Code, fail};
use crate::output::Out;
use crate::project::Project;
use crate::store::RunStore;

/// A run's results: `--run` is a run ID, `latest`, or a `results.json` file
/// (in CI, usually the one saved from the last run on the main branch).
pub fn load_run(project: &Project, run: Option<&str>) -> Result<(Results, Option<RunStore>)> {
    let run = run.unwrap_or("latest");
    let as_path = Path::new(run);
    if as_path.is_file() {
        let bytes = std::fs::read(as_path).with_context(|| format!("cannot read {run}"))?;
        let results: Results = serde_json::from_slice(&bytes).map_err(|e| {
            fail(
                Code::Usage,
                format!("{run} is not a RelicDig results.json: {e}"),
            )
        })?;
        return Ok((results, None));
    }
    let id = crate::store::resolve_run(&project.out_dir, run).map_err(|e| {
        fail(
            Code::Usage,
            format!("{e:#}; or pass --run with a results.json"),
        )
    })?;
    let store = RunStore::open(&project.out_dir, &id)?;
    let results = store.read_results()?;
    Ok((results, Some(store)))
}

fn explain(out: &Out, im: &Impact) {
    if im.all {
        for r in &im.all_reasons {
            out.warn(&format!("every test is selected: {r}"));
        }
    }
    for t in &im.selected {
        if !im.all {
            eprintln!("  {} ({})", t.title, t.reasons.join("; "));
        }
    }
    for b in &im.uncovered {
        let new = if b.new { ", new" } else { "" };
        eprintln!("  not covered: {}:{} {}{new}", b.path, b.line, b.name);
    }
}

pub async fn run(global: &Global, args: &ImpactArgs, out: &Out) -> Result<Code> {
    let project = Project::load(global, out, &[]).await?;
    let (results, store) = load_run(&project, args.run.as_deref())?;
    let changes = crate::changes::collect(&project, &args.base, args.head.as_deref())?;
    let head = args.head.clone().unwrap_or_else(|| "working tree".into());
    let im = impact::compute(&results, &changes.files, &args.base, &head);
    if !global.quiet && !global.json {
        eprintln!(
            "{} changed, {} changed blocks, {} selected of {}{}",
            crate::commands::count(changes.files.len(), "file"),
            im.changed.len(),
            crate::commands::count(im.selected.len(), "test"),
            results.tests.len(),
            if im.all { " (all)" } else { "" }
        );
        explain(out, &im);
    }
    if let Some(store) = &store {
        let path = store.dir.join("impact.json");
        std::fs::write(&path, serde_json::to_vec_pretty(&im)?)
            .with_context(|| format!("cannot write {}", path.display()))?;
        if store.dir.join("report").is_dir() {
            crate::commands::report::write_all(
                store,
                &results,
                &[rd_config::ReportFormat::Html],
                None,
                false,
                project.cfg.ai.as_ref(),
                out,
            )?;
        }
    }
    out.event(
        "impact",
        json!({ "base": im.base, "head": im.head, "all": im.all, "selected": im.tests, "uncovered": im.uncovered.len() }),
    );
    match args.print {
        ImpactPrint::Grep => println!("{}", impact::grep_pattern(&im)),
        ImpactPrint::Files => {
            for t in &im.selected {
                println!("{}:{}", t.file, t.line);
            }
        }
        ImpactPrint::Json => println!("{}", serde_json::to_string_pretty(&im)?),
    }
    Ok(Code::Success)
}
