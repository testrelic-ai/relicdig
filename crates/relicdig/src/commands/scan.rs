// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `relicdig scan`: validate the config, resolve sources and list files,
//! blocks and tests. Runs nothing from the user's project.

use anyhow::{Context, Result};
use serde_json::json;

use crate::cli::Global;
use crate::exit::Code;
use crate::output::{Out, Style};
use crate::project::{Project, kinds_summary};

pub async fn run(global: &Global, out: &Out) -> Result<Code> {
    out.stage(1, 3, "Loading config");
    let project = Project::load(global, out, &[]).await?;
    let cfg = &project.cfg;
    out.line(&format!(
        "      {} ({}), project {}",
        cfg.file.display(),
        cfg.format,
        cfg.project
    ));
    for s in project.source_infos() {
        out.event(
            "source_resolved",
            serde_json::to_value(&s).unwrap_or_default(),
        );
        out.detail(&format!(
            "      source {}: {}",
            s.name,
            s.path.as_deref().unwrap_or("")
        ));
    }

    out.stage(2, 3, "Scanning code");
    let scan = project.scan()?;
    let fe_files: Vec<_> = scan.frontend.iter().collect();
    out.line(&format!(
        "      frontend: {}, {} ({})",
        super::count(scan.frontend.len(), "file"),
        super::count(scan.frontend_blocks(), "block"),
        kinds_summary(&fe_files)
    ));
    for (name, files) in &scan.backends {
        let refs: Vec<_> = files.iter().collect();
        let blocks: usize = files.iter().map(|f| f.blocks.len()).sum();
        out.line(&format!(
            "      backend {name}: {}, {} ({})",
            super::count(files.len(), "file"),
            super::count(blocks, "block"),
            kinds_summary(&refs)
        ));
    }
    for n in &scan.notes {
        out.line(&format!("      {n}"));
    }
    if out.verbose > 0 {
        for (tier, f) in scan.all() {
            out.detail(&format!(
                "      {} {}/{} [{}]",
                tier.as_str(),
                f.source,
                f.path,
                f.lang.as_str()
            ));
            for b in &f.blocks {
                out.detail(&format!(
                    "          L{:<4} {:<9} {}",
                    b.start_line,
                    b.kind.as_str(),
                    b.name
                ));
            }
        }
    }
    for (path, why) in &scan.skipped {
        out.warn(&format!("skipped {path}: {why}"));
    }

    out.stage(3, 3, "Finding tests");
    let e2e_root = project.e2e_root()?;
    let tests = match project.cfg.e2e.runner {
        rd_config::RunnerKind::Dotnet => rd_scan::discover_csharp_tests(&e2e_root),
        _ => rd_scan::discover_tests(&e2e_root),
    }
    .context("reading the test files")?;
    out.line(&format!(
        "      {} in {}",
        super::count(tests.len(), "test"),
        e2e_root.display()
    ));
    for t in &tests {
        out.detail(&format!("          {}:{}  {}", t.file, t.line, t.title));
    }

    // Built only for --json: with every file record this payload is large.
    if out.json {
        out.event(
            "scan_done",
            json!({
                "frontend": { "files": scan.frontend.len(), "blocks": scan.frontend_blocks() },
                "backend": { "files": scan.backend_files(), "blocks": scan.backend_blocks() },
                "tests": tests.iter().map(|t| json!({ "file": t.file, "line": t.line, "title": t.title })).collect::<Vec<_>>(),
                "files": scan.records(),
                "elapsed_ms": scan.elapsed.as_millis() as u64,
                "cache_hits": scan.cache_hits,
            }),
        );
    }
    out.result(&format!(
        "{} {} · {} · {} ({} ms)",
        out.paint(Style::Green, "scan ok:"),
        super::count(scan.frontend_blocks(), "frontend block"),
        super::count(scan.backend_blocks(), "backend block"),
        super::count(tests.len(), "test"),
        scan.elapsed.as_millis()
    ));
    Ok(Code::Success)
}
