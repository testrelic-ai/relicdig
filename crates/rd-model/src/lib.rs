// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The results schema (v1) shared by every RelicDig component.
//!
//! `results.json` is the one contract between the CLI, every reporter and any
//! future integration. Within schema v1 types only gain optional fields.

pub mod ids;
pub mod suggestions;

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use ids::{
    block_id, block_id_scoped, file_id, file_id_scoped, new_run_id, sha12, sha256_hex, test_id,
};

/// Current `results.json` schema version.
pub const SCHEMA_VERSION: u32 = 1;

/// Which tier a file belongs to.
#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Frontend,
    Backend,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::Frontend => "frontend",
            Tier::Backend => "backend",
        }
    }
}

/// The unit the report counts.
#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[serde(rename_all = "lowercase")]
pub enum BlockKind {
    Function,
    Method,
    Callback,
    Branch,
}

impl BlockKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BlockKind::Function => "function",
            BlockKind::Method => "method",
            BlockKind::Callback => "callback",
            BlockKind::Branch => "branch",
        }
    }

    /// Functions, methods and callbacks are function-like; branches are not.
    pub fn is_function_like(self) -> bool {
        !matches!(self, BlockKind::Branch)
    }
}

/// A block as recorded in `results.json`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub id: String,
    pub kind: BlockKind,
    pub name: String,
    pub start_line: u32,
    pub end_line: u32,
    pub parent: Option<String>,
}

/// One source file whose code the report covers.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct FileRecord {
    pub id: String,
    pub tier: Tier,
    pub source: String,
    /// Path relative to the source's root folder, with `/` separators.
    pub path: String,
    pub sha256: String,
    /// Language the scanner used (`javascript`, `typescript`, `tsx`, `python`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Name of the backend this file belongs to (backend tier only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    /// Set when another record reports the same source file too (a Next.js
    /// module that runs in the browser and on the server): this record's
    /// file and block IDs are computed with this scope, e.g. `backend:next`.
    /// The first role to report a file keeps the plain IDs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub blocks: Vec<Block>,
    /// Lines that can be hit or missed (every other line is neutral).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub code_lines: Vec<u32>,
}

/// Name and version of the tool that wrote the results.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    pub name: String,
    pub version: String,
}

impl Default for Tool {
    fn default() -> Self {
        Tool {
            name: "relicdig".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        }
    }
}

/// Facts about one run.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct RunInfo {
    pub id: String,
    pub project: String,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default)]
    pub wall_ms: u64,
    pub workers: u32,
    pub mode: String,
    pub config_sha256: String,
    /// True when the run stopped early (Ctrl+C or a fatal error).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
    /// The test runner and its version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner: Option<RunnerInfo>,
    /// How the frontend was served (`serve` or `proxy`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frontend_mode: Option<String>,
    /// Backends behind the gateway.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub backends: Vec<BackendInfo>,
    /// The settle-window cap in force (`run.max_settle_ms`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_settle_ms: Option<u64>,
    /// Counters RelicDig measured during the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<Telemetry>,
}

/// The test runner that ran the suite.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct RunnerInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// One backend behind the gateway.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct BackendInfo {
    pub name: String,
    pub runtime: String,
}

/// Run-wide counters for the report's telemetry panel.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq, Eq)]
pub struct Telemetry {
    /// Browser block hits that arrived with no test window open (dropped).
    #[serde(default)]
    pub hits_between_tests: u64,
    /// Backend requests that finished after their test's window closed.
    #[serde(default)]
    pub late_requests: u64,
    /// Times a backend process exited during the run.
    #[serde(default)]
    pub backend_crashes: u32,
    /// Time from the start of the run until the first test started.
    #[serde(default)]
    pub startup_ms: u64,
    /// RelicDig's own time per test, averaged: each test's cycle (reset, run,
    /// settle, read, correlate, write) minus the test's duration and settle time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overhead_ms: Option<u64>,
    /// Workers that stopped after a second crash in their stack.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub workers_stopped: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// Local folder or Git repository.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Local,
    Git,
}

/// Exactly which code a source resolved to.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct SourceInfo {
    pub name: String,
    pub kind: SourceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// Final state of one test.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TestStatus {
    #[serde(rename = "passed")]
    Passed,
    #[serde(rename = "failed")]
    Failed,
    #[serde(rename = "timedOut")]
    TimedOut,
    #[serde(rename = "skipped")]
    Skipped,
    #[serde(rename = "infra_error")]
    InfraError,
}

impl TestStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TestStatus::Passed => "passed",
            TestStatus::Failed => "failed",
            TestStatus::TimedOut => "timedOut",
            TestStatus::Skipped => "skipped",
            TestStatus::InfraError => "infra_error",
        }
    }

    /// Failed, timed out or broken by infrastructure.
    pub fn is_failure(self) -> bool {
        matches!(
            self,
            TestStatus::Failed | TestStatus::TimedOut | TestStatus::InfraError
        )
    }
}

/// One request the gateway forwarded to a backend during a test.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct RequestRecord {
    pub method: String,
    pub path: String,
    /// HTTP status; 502 when the backend could not be reached; 0 when no
    /// response had arrived when the test's window closed (e.g. the backend crashed).
    pub status: u16,
    pub ms: u64,
    pub backend: String,
    pub traceparent: String,
}

/// What one test executed in one file.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq, Eq)]
pub struct FileCoverage {
    pub blocks: Vec<String>,
    pub lines_hit: Vec<u32>,
    pub lines_miss: Vec<u32>,
}

impl FileCoverage {
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty() && self.lines_hit.is_empty()
    }
}

/// One test and everything it executed.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct TestResult {
    pub id: String,
    pub title: String,
    pub file: String,
    pub line: u32,
    pub project: String,
    pub status: TestStatus,
    pub duration_ms: u64,
    pub settled_ms: u64,
    /// True when the settle window hit `max_settle_ms` while work was still in flight.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub settle_capped: bool,
    pub error: Option<String>,
    pub trace_id: String,
    pub worker: u32,
    /// Repeat index when the run used `--repeat` (0-based).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<u32>,
    /// With `--repeat N`: how many times the test ran. Its coverage is then
    /// the union of all runs, and its status the first failure, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeats: Option<u32>,
    /// With `--repeat N`: the status of each run, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repeat_statuses: Vec<TestStatus>,
    /// With `--repeat N`: block IDs hit in some runs of this test but not in
    /// others.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nondeterministic: Vec<String>,
    pub requests: Vec<RequestRecord>,
    /// File ID -> coverage. Files the test executed nothing in are left out.
    pub coverage: BTreeMap<String, FileCoverage>,
}

/// Something the user should know about the run.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub message: String,
}

/// `results.json`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct Results {
    pub schema_version: u32,
    pub tool: Tool,
    pub run: RunInfo,
    pub sources: Vec<SourceInfo>,
    pub files: Vec<FileRecord>,
    pub tests: Vec<TestResult>,
    pub warnings: Vec<Warning>,
}

impl Results {
    /// Look up a file by ID.
    pub fn file(&self, id: &str) -> Option<&FileRecord> {
        self.files.iter().find(|f| f.id == id)
    }

    /// Total and reached block counts for a tier, over all tests.
    pub fn tier_block_totals(&self, tier: Tier) -> (usize, usize) {
        let mut total = 0;
        let mut reached = std::collections::HashSet::new();
        for f in self.files.iter().filter(|f| f.tier == tier) {
            total += f.blocks.len();
            for t in &self.tests {
                if let Some(c) = t.coverage.get(&f.id) {
                    reached.extend(c.blocks.iter().map(String::as_str));
                }
            }
        }
        (reached.len(), total)
    }

    /// Blocks one test hit in a tier.
    pub fn test_tier_blocks(&self, test: &TestResult, tier: Tier) -> usize {
        test.coverage
            .iter()
            .filter(|(fid, _)| self.file(fid).is_some_and(|f| f.tier == tier))
            .map(|(_, c)| c.blocks.len())
            .sum()
    }
}

/// The JSON Schema of `results.json`, as committed in `schema/results.v1.json`.
pub fn json_schema() -> serde_json::Value {
    let schema = schemars::schema_for!(Results);
    serde_json::to_value(&schema).expect("schema serializes")
}

/// [`json_schema`] rendered the way it is committed (pretty, trailing newline).
pub fn json_schema_string() -> String {
    let mut s = serde_json::to_string_pretty(&json_schema()).expect("schema serializes");
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_names_match_the_spec() {
        let names: Vec<String> = [
            TestStatus::Passed,
            TestStatus::Failed,
            TestStatus::TimedOut,
            TestStatus::Skipped,
            TestStatus::InfraError,
        ]
        .iter()
        .map(|s| serde_json::to_string(s).unwrap())
        .collect();
        assert_eq!(
            names,
            [
                "\"passed\"",
                "\"failed\"",
                "\"timedOut\"",
                "\"skipped\"",
                "\"infra_error\""
            ]
        );
    }

    #[test]
    fn committed_schema_matches_the_types() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/results.v1.json");
        let want = json_schema_string();
        if std::env::var_os("RELICDIG_BLESS").is_some() {
            std::fs::write(&path, &want).unwrap();
        }
        let have = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert!(
            have == want,
            "schema/results.v1.json is out of date; run `RELICDIG_BLESS=1 cargo test -p rd-model`"
        );
    }
}
