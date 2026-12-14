// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The run folder. Each test's result is written as it finishes, so a crash
//! loses at most the test that was running; `results.json` is assembled from
//! those files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rd_model::suggestions::SuggestionsFile;
use rd_model::{Results, TestResult};
use serde::{Deserialize, Serialize};

pub struct RunStore {
    pub dir: PathBuf,
}

/// `run.json`: everything in `results.json` except the tests, plus the run order.
#[derive(Serialize, Deserialize)]
pub struct Header {
    pub results: Results,
    /// Test result file stems in the order they ran.
    pub order: Vec<String>,
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, data).with_context(|| format!("cannot write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

impl RunStore {
    pub fn create(out_dir: &Path, id: &str) -> Result<RunStore> {
        let dir = out_dir.join("runs").join(id);
        for sub in ["tests", "logs"] {
            std::fs::create_dir_all(dir.join(sub))
                .with_context(|| format!("cannot create {}", dir.join(sub).display()))?;
        }
        Ok(RunStore { dir })
    }

    pub fn open(out_dir: &Path, id: &str) -> Result<RunStore> {
        let dir = out_dir.join("runs").join(id);
        anyhow::ensure!(
            dir.is_dir(),
            "run `{id}` not found in {}",
            out_dir.join("runs").display()
        );
        Ok(RunStore { dir })
    }

    pub fn logs(&self) -> PathBuf {
        self.dir.join("logs")
    }

    pub fn write_header(&self, header: &Header) -> Result<()> {
        write_atomic(
            &self.dir.join("run.json"),
            &serde_json::to_vec_pretty(header)?,
        )
    }

    pub fn read_header(&self) -> Result<Header> {
        let data = std::fs::read(self.dir.join("run.json")).context("run.json is missing")?;
        Ok(serde_json::from_slice(&data)?)
    }

    /// Write one test result; returns the file stem used.
    pub fn write_test(&self, t: &TestResult) -> Result<String> {
        let stem = match t.repeat {
            Some(r) => format!("{}-r{r}", t.id),
            None => t.id.clone(),
        };
        write_atomic(
            &self.dir.join("tests").join(format!("{stem}.json")),
            &serde_json::to_vec_pretty(t)?,
        )?;
        Ok(stem)
    }

    /// Assemble `results.json` from the header and the per-test files.
    pub fn assemble(&self) -> Result<Results> {
        let header = self.read_header()?;
        let mut results = header.results;
        let mut by_stem: BTreeMap<String, TestResult> = BTreeMap::new();
        for entry in std::fs::read_dir(self.dir.join("tests"))? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "json") {
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if let Ok(t) = serde_json::from_slice::<TestResult>(&std::fs::read(&path)?) {
                    by_stem.insert(stem, t);
                }
            }
        }
        let mut tests = Vec::with_capacity(by_stem.len());
        for stem in &header.order {
            if let Some(t) = by_stem.remove(stem) {
                tests.push(t);
            }
        }
        tests.extend(by_stem.into_values());
        results.tests = tests;
        Ok(results)
    }

    pub fn write_results(&self, results: &Results) -> Result<PathBuf> {
        let path = self.dir.join("results.json");
        write_atomic(&path, &serde_json::to_vec_pretty(results)?)?;
        Ok(path)
    }

    /// Folder for the prompt and raw answers behind `suggestions.json`.
    pub fn suggestions_dir(&self) -> PathBuf {
        self.dir.join("suggestions")
    }

    pub fn write_suggestions(&self, s: &SuggestionsFile) -> Result<PathBuf> {
        let path = self.dir.join("suggestions.json");
        write_atomic(&path, &serde_json::to_vec_pretty(s)?)?;
        Ok(path)
    }

    /// `suggestions.json` and the prompt text, when the run has them.
    pub fn read_suggestions(&self) -> Option<(SuggestionsFile, Option<String>)> {
        let data = std::fs::read(self.dir.join("suggestions.json")).ok()?;
        let s: SuggestionsFile = serde_json::from_slice(&data).ok()?;
        let prompt = std::fs::read_to_string(self.suggestions_dir().join("prompt.md")).ok();
        Some((s, prompt))
    }

    /// Write a file under `suggestions/`.
    pub fn write_suggestion_file(&self, name: &str, data: &[u8]) -> Result<PathBuf> {
        let dir = self.suggestions_dir();
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("cannot create {}", dir.display()))?;
        let path = dir.join(name);
        write_atomic(&path, data)?;
        Ok(path)
    }

    pub fn read_results(&self) -> Result<Results> {
        let path = self.dir.join("results.json");
        if !path.is_file() {
            // A crashed run: rebuild from the per-test files.
            return self.assemble();
        }
        let data = std::fs::read(&path)?;
        serde_json::from_slice(&data)
            .with_context(|| format!("{} is not a valid results file", path.display()))
    }
}

/// Point `latest` at a run: a symlink, or a text file on Windows.
pub fn mark_latest(out_dir: &Path, id: &str) -> Result<()> {
    let latest = out_dir.join("latest");
    let target = format!("runs/{id}");
    #[cfg(unix)]
    {
        let _ = std::fs::remove_file(&latest);
        std::os::unix::fs::symlink(&target, &latest).context("cannot update .relicdig/latest")?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&latest, format!("{target}\n")).context("cannot update .relicdig/latest")?;
    }
    Ok(())
}

/// Resolve `latest` or a run ID.
pub fn resolve_run(out_dir: &Path, run: &str) -> Result<String> {
    if run != "latest" {
        return Ok(run.to_string());
    }
    let latest = out_dir.join("latest");
    let target = match std::fs::read_link(&latest) {
        Ok(t) => t.to_string_lossy().into_owned(),
        Err(_) => std::fs::read_to_string(&latest)
            .with_context(|| {
                format!(
                    "no runs yet in {} (run `relicdig run` first)",
                    out_dir.display()
                )
            })?
            .trim()
            .to_string(),
    };
    Ok(target
        .replace('\\', "/")
        .trim_start_matches("runs/")
        .to_string())
}

/// Per-test durations from earlier runs, for scheduling.
#[derive(Serialize, Deserialize, Default)]
pub struct History {
    pub durations_ms: BTreeMap<String, u64>,
}

/// Durations (ms) of each test's last run, by test ID; empty when there is no history.
pub fn read_history(out_dir: &Path) -> BTreeMap<String, u64> {
    std::fs::read(out_dir.join("history.json"))
        .ok()
        .and_then(|d| serde_json::from_slice::<History>(&d).ok())
        .map(|h| h.durations_ms)
        .unwrap_or_default()
}

pub fn update_history(out_dir: &Path, results: &Results) -> Result<()> {
    let path = out_dir.join("history.json");
    let mut h: History = std::fs::read(&path)
        .ok()
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default();
    for t in &results.tests {
        h.durations_ms.insert(t.id.clone(), t.duration_ms);
    }
    write_atomic(&path, &serde_json::to_vec_pretty(&h)?)
}
