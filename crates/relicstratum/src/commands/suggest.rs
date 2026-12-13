// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! `relicstratum suggest`, and the suggestion step of `run --suggest`: ask the
//! model in the `ai` block for the tests a run is missing, check the answer,
//! and save it as `suggestions.json` for the report. A failure here never
//! changes a run's exit code.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::Result;
use rs_config::{AiProvider, AiSettings, ReportFormat};
use rs_model::Results;
use rs_model::suggestions::{
    GapRef, SUGGESTIONS_VERSION, Sent, SuggestFailure, SuggestStatus, SuggestionsFile,
    model_display_name,
};
use rs_suggest::{Gap, PromptInput, TestFile};
use serde_json::json;

use crate::cli::{Global, SuggestArgs};
use crate::commands::report;
use crate::exit::{Code, fail};
use crate::output::Out;
use crate::project::Project;
use crate::store::{self, RunStore};

/// `1234567` → `1,234,567`.
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn kb(bytes: u64) -> String {
    format!("{:.1} KB", bytes as f64 / 1024.0)
}

/// The settings for this call: the config's `ai` block, with flags on top.
/// A `--provider` other than the config's starts from that provider's defaults.
pub fn settings(
    cfg: Option<&AiSettings>,
    provider: Option<AiProvider>,
    model: Option<&str>,
    base_url: Option<&str>,
) -> Result<AiSettings> {
    let usage = |list: Vec<rs_config::AiProblem>| {
        let lines: Vec<String> = list
            .into_iter()
            .map(|(key, msg, fix)| {
                let flag = match key {
                    "model" => " (or pass --model)",
                    "base_url" => " (or pass --base-url)",
                    _ => "",
                };
                format!("{msg}; {fix}{flag}")
            })
            .collect();
        fail(Code::Usage, lines.join("\n"))
    };
    match (cfg, provider) {
        (None, None) => Err(fail(
            Code::Usage,
            "no AI provider is set: add an `ai` block to the config (see docs/configuration.md), or pass --provider",
        )),
        (Some(c), p) if p.is_none_or(|p| p == c.provider) => {
            if model.is_none() && base_url.is_none() {
                return Ok(c.clone());
            }
            rs_config::resolve_ai(
                c.provider,
                Some(model.unwrap_or(&c.model)),
                c.api_key_env.as_deref(),
                Some(base_url.unwrap_or(&c.base_url)),
                c.send,
                c.max_suggestions,
                Some(&c.timeout_s.to_string()),
            )
            .map_err(usage)
        }
        (c, Some(p)) => rs_config::resolve_ai(
            p,
            model,
            None,
            base_url,
            c.map(|c| c.send).unwrap_or_default(),
            c.map(|c| c.max_suggestions).unwrap_or(10),
            c.map(|c| c.timeout_s.to_string()).as_deref(),
        )
        .map_err(usage),
        (Some(_), None) => unreachable!("handled above"),
    }
}

/// Find a test file the runner named relative to its test folder.
fn find_test_file(root: &Path, file: &str) -> Option<PathBuf> {
    let direct = root.join(file);
    if direct.is_file() {
        return Some(direct);
    }
    let want = file.replace('\\', "/");
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if depth < 8
                    && !matches!(
                        name.as_str(),
                        "node_modules" | ".git" | ".relicstratum" | "dist" | "build"
                    )
                {
                    stack.push((p, depth + 1));
                }
            } else if p
                .to_string_lossy()
                .replace('\\', "/")
                .ends_with(&format!("/{want}"))
            {
                return Some(p);
            }
        }
    }
    None
}

/// The run's test files, in run order, with their text when it can be read.
fn test_files(results: &Results, e2e_root: Option<&Path>) -> Vec<TestFile> {
    let mut files: Vec<TestFile> = Vec::new();
    for t in &results.tests {
        let title = t.title.clone();
        match files.iter_mut().find(|f| f.path == t.file) {
            Some(f) => f.titles.push(title),
            None => files.push(TestFile {
                path: t.file.clone(),
                text: e2e_root
                    .and_then(|r| find_test_file(r, &t.file))
                    .and_then(|p| std::fs::read_to_string(p).ok()),
                titles: vec![title],
            }),
        }
    }
    files
}

/// Everything the suggestion step needs.
pub struct Step<'a> {
    pub out: &'a Out,
    pub store: &'a RunStore,
    pub results: &'a Results,
    pub settings: &'a AiSettings,
    pub e2e_root: Option<PathBuf>,
    pub base_url_env: Option<String>,
    pub dry_run: bool,
}

/// What the step did.
pub enum Done {
    /// `suggestions.json` was written (it may record a failure).
    Written(Box<SuggestionsFile>),
    /// `--dry-run`: the prompt was saved and nothing was sent.
    DryRun(PathBuf),
}

fn failed_file(
    step: &Step<'_>,
    gaps: &[Gap],
    sent: Sent,
    failure: SuggestFailure,
) -> SuggestionsFile {
    let s = step.settings;
    SuggestionsFile {
        version: SUGGESTIONS_VERSION,
        run_id: step.results.run.id.clone(),
        status: SuggestStatus::Failed,
        provider: s.provider.as_str().into(),
        model: s.model.clone(),
        model_name: model_display_name(&s.model),
        base_url: s.base_url.clone(),
        generated_at: crate::commands::run::now_rfc3339(),
        duration_ms: 0,
        send: s.send.as_str().into(),
        sent,
        usage: None,
        returned: 0,
        gaps: gap_refs(gaps),
        suggestions: Vec::new(),
        dropped: Vec::new(),
        error: Some(failure),
    }
}

fn gap_refs(gaps: &[Gap]) -> Vec<GapRef> {
    gaps.iter()
        .map(|g| GapRef {
            id: g.id.clone(),
            file: g.file_id.clone(),
            block: g.block_id.clone(),
        })
        .collect()
}

/// Ask for suggestions for one run and save what came back.
pub async fn step(st: &Step<'_>) -> Result<Done> {
    let s = st.settings;
    let out = st.out;
    let gaps = rs_suggest::gaps(st.results);
    let head = format!("      {} · {}", s.provider.as_str(), s.model);
    if gaps.is_empty() && !st.dry_run {
        out.line(&format!(
            "{head} · no gaps: every block was reached, nothing to ask"
        ));
        let file = SuggestionsFile {
            version: SUGGESTIONS_VERSION,
            run_id: st.results.run.id.clone(),
            status: SuggestStatus::Ok,
            provider: s.provider.as_str().into(),
            model: s.model.clone(),
            model_name: model_display_name(&s.model),
            base_url: s.base_url.clone(),
            generated_at: crate::commands::run::now_rfc3339(),
            duration_ms: 0,
            send: s.send.as_str().into(),
            sent: Sent::default(),
            usage: None,
            returned: 0,
            gaps: Vec::new(),
            suggestions: Vec::new(),
            dropped: Vec::new(),
            error: None,
        };
        st.store.write_suggestions(&file)?;
        return Ok(Done::Written(Box::new(file)));
    }
    let (sources, _) = report::sources(st.results);
    let files = test_files(st.results, st.e2e_root.as_deref());
    let runner = st.results.run.runner.as_ref().map(|r| {
        let name = if r.name == "playwright" {
            "Playwright".to_string()
        } else {
            r.name.clone()
        };
        match &r.version {
            Some(v) => format!("{name} {v}"),
            None => name,
        }
    });
    let prompt = rs_suggest::prompt::build(&PromptInput {
        results: st.results,
        gaps: &gaps,
        sources: &sources,
        test_files: &files,
        send: s.send,
        max_suggestions: s.max_suggestions,
        base_url_env: st.base_url_env.as_deref(),
        runner,
    });
    let prompt_path = st
        .store
        .write_suggestion_file("prompt.md", prompt.markdown().as_bytes())?;
    let sent = prompt.sent.clone();
    let what = format!(
        "{}, {}, {} ({})",
        super::count(sent.gaps as usize, "gap"),
        super::count(sent.test_files as usize, "test file"),
        super::count(sent.routes as usize, "route"),
        kb(sent.bytes)
    );
    if st.dry_run {
        out.line(&format!(
            "      {} · {} · {} ({})",
            super::count(sent.gaps as usize, "gap"),
            super::count(sent.test_files as usize, "test file"),
            s.provider.as_str(),
            s.model
        ));
        return Ok(Done::DryRun(prompt_path));
    }
    out.line(&format!("{head} · {what}"));
    out.event(
        "suggest_started",
        json!({ "provider": s.provider.as_str(), "model": s.model, "base_url": s.base_url, "sent": sent }),
    );

    let key = match rs_suggest::read_key(s) {
        Ok(k) => k,
        Err(f) => {
            let file = failed_file(st, &gaps, sent, *f);
            st.store.write_suggestions(&file)?;
            return Ok(Done::Written(Box::new(file)));
        }
    };
    let outcome = rs_suggest::run(&rs_suggest::Job {
        settings: s,
        key,
        prompt: &prompt,
        gaps: &gaps,
        run_id: &st.results.run.id,
    })
    .await;
    if !outcome.responses.is_empty() {
        st.store.write_suggestion_file(
            "response.json",
            &serde_json::to_vec_pretty(&outcome.responses)?,
        )?;
    }
    let mut file = failed_file(
        st,
        &gaps,
        sent,
        SuggestFailure {
            kind: String::new(),
            status: None,
            code: None,
            message: String::new(),
            fix: String::new(),
            request_id: None,
        },
    );
    file.duration_ms = outcome.duration_ms;
    file.usage = outcome.usage.clone();
    if let Some(m) = &outcome.model {
        // Keep the configured ID; note a different one only in the log.
        if m != &s.model {
            tracing::debug!(answered_by = %m, "the provider named another model");
        }
    }
    if let Some(c) = &outcome.checked {
        file.returned = c.returned;
        file.suggestions = c.suggestions.clone();
        file.dropped = c.dropped.clone();
    }
    file.error = outcome.failure.clone();
    file.status = if outcome.failure.is_some() {
        SuggestStatus::Failed
    } else {
        SuggestStatus::Ok
    };
    st.store.write_suggestions(&file)?;

    if let Some(c) = &outcome.checked {
        let unknown = c
            .dropped
            .iter()
            .filter(|d| d.reason.starts_with("pointed at"))
            .count();
        let why = match (c.dropped.len(), unknown) {
            (0, _) => String::new(),
            (1, 1) => " (pointed at an unknown gap)".into(),
            (n, u) if n == u => " (pointed at unknown gaps)".into(),
            _ => " (see suggestions.json)".into(),
        };
        let dropped = if c.dropped.is_empty() {
            String::new()
        } else {
            format!(" · dropped {}{why}", c.dropped.len())
        };
        out.line(&format!(
            "      {} back in {:.1} s · kept {}{dropped}",
            c.returned,
            outcome.duration_ms as f64 / 1000.0,
            c.suggestions.len()
        ));
        let reached: BTreeSet<&str> = c
            .suggestions
            .iter()
            .flat_map(|x| x.gaps.iter().map(String::as_str))
            .collect();
        let tokens = outcome
            .usage
            .as_ref()
            .map(|u| {
                format!(
                    " · {} in / {} out tokens",
                    thousands(u.input_tokens),
                    thousands(u.output_tokens)
                )
            })
            .unwrap_or_default();
        if !c.suggestions.is_empty() {
            out.line(&format!(
                "      would reach {} of {} gaps{tokens}",
                reached.len(),
                gaps.len()
            ));
        }
    }
    out.event(
        "suggest_finished",
        json!({ "status": file.status, "suggestions": file.suggestions.len(), "dropped": file.dropped.len(),
                "usage": file.usage, "duration_ms": file.duration_ms, "error": file.error }),
    );
    Ok(Done::Written(Box::new(file)))
}

/// One line for a failure, for warnings and errors.
pub fn failure_line(f: &SuggestFailure) -> String {
    let head = match (f.kind.as_str(), f.status, &f.code) {
        ("http", Some(st), Some(code)) => format!("the model call returned {st} {code}: "),
        ("http", Some(st), None) => format!("the model call returned {st}: "),
        _ => String::new(),
    };
    format!("{head}{}", f.message.trim_end_matches('.'))
}

/// `relicstratum suggest`.
pub async fn run(global: &Global, args: &SuggestArgs, out: &Out) -> Result<Code> {
    let project = Project::load_optional(global)?;
    let cwd = std::env::current_dir()?;
    let out_dir = match (&global.run_dir, &project) {
        (Some(p), _) if p.is_absolute() => p.clone(),
        (Some(p), _) => cwd.join(p),
        (None, Some(pr)) => pr.out_dir.clone(),
        (None, None) => cwd.join(".relicstratum"),
    };
    let settings = settings(
        project.as_ref().and_then(|p| p.cfg.ai.as_ref()),
        args.provider.map(|p| p.to_config()),
        args.model.as_deref(),
        args.base_url.as_deref(),
    )?;
    let total = if args.dry_run { 2 } else { 3 };
    let id = store::resolve_run(&out_dir, &args.run)?;
    out.stage(1, total, &format!("Loading run {id}"));
    let store = RunStore::open(&out_dir, &id)?;
    let results = store.read_results()?;
    let st = Step {
        out,
        store: &store,
        results: &results,
        settings: &settings,
        e2e_root: project.as_ref().and_then(|p| p.e2e_root().ok()),
        base_url_env: project.as_ref().map(|p| p.cfg.e2e.base_url_env.clone()),
        dry_run: args.dry_run,
    };
    if args.dry_run {
        out.stage(2, total, "Building prompt");
        if let Done::DryRun(path) = step(&st).await? {
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            out.line(&format!("      prompt: {} ({})", path.display(), kb(size)));
            out.line("      nothing sent (--dry-run)");
        }
        return Ok(Code::Success);
    }
    out.stage(2, total, &format!("Asking {}", settings.model));
    let Done::Written(file) = step(&st).await? else {
        return Ok(Code::Success);
    };
    out.stage(3, total, "Writing report");
    let written = report::write_all(
        &store,
        &results,
        &[ReportFormat::Html],
        project.as_ref().map(|p| p.cfg.dir.as_path()),
        args.redact_source,
        project.as_ref().and_then(|p| p.cfg.ai.as_ref()),
        out,
    )?;
    out.line(&format!(
        "      suggestions: {}",
        store.dir.join("suggestions.json").display()
    ));
    if let Some((_, html)) = written.iter().find(|(f, _)| *f == ReportFormat::Html) {
        out.line(&format!("      report:      {}", html.display()));
        if args.open && std::env::var_os("CI").is_none() {
            report::open(html);
        }
    }
    if let Some(f) = &file.error {
        return Err(fail(
            Code::Environment,
            format!("suggestions failed: {}\n  fix: {}", failure_line(f), f.fix),
        ));
    }
    let n = file.suggestions.len();
    out.result(&format!(
        "{n} suggested test{} for run {id}",
        if n == 1 { "" } else { "s" }
    ));
    Ok(Code::Success)
}
