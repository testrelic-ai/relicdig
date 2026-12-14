// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Test runner adapters. v1 ships Playwright and `dotnet test`; Cypress and
//! WebdriverIO plug in behind the same trait later.

pub mod dotnet;
pub mod playwright;

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use rd_model::TestStatus;
use serde::{Deserialize, Serialize};

pub use dotnet::DotnetTest;
pub use playwright::Playwright;

#[derive(thiserror::Error, Debug)]
pub enum RunnerError {
    #[error("cannot start the test runner: {0}")]
    Spawn(String),
    #[error("listing tests failed: {message}\n{tail}")]
    List { message: String, tail: String },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, RunnerError>;

/// One test as the runner names it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TestCase {
    pub id: String,
    pub project: String,
    /// File relative to the runner's test folder (Playwright's `testDir`).
    pub file: String,
    pub line: u32,
    pub column: u32,
    /// Describe titles and the test title, joined by ` › `.
    pub title: String,
}

#[derive(Debug, Clone)]
pub struct Outcome {
    pub status: TestStatus,
    pub duration_ms: u64,
    pub error: Option<String>,
}

#[async_trait]
pub trait Runner: Send + Sync {
    /// The runner's name for the report, e.g. `playwright`.
    fn name(&self) -> &'static str;
    /// The runner's version, once [`Runner::list`] has run.
    fn version(&self) -> Option<String>;
    /// Every test, in the runner's order.
    async fn list(&self, log: &Path) -> Result<Vec<TestCase>>;
    /// Run exactly one test against `base_url`.
    async fn run_one(
        &self,
        test: &TestCase,
        base_url: &str,
        timeout: Duration,
        log: &Path,
    ) -> Result<Outcome>;

    /// Fixture mode: run `tests` in one process against `base_url`, each
    /// `repeat_each` times, with `env` added. The tests report themselves to
    /// RelicDig through the fixture; this returns the process's exit code
    /// (`None` when it ran past `timeout` and was stopped).
    async fn run_batch(
        &self,
        tests: &[TestCase],
        base_url: &str,
        env: &[(String, String)],
        repeat_each: u32,
        timeout: Duration,
        log: &Path,
    ) -> Result<Option<i32>> {
        let _ = (tests, base_url, env, repeat_each, timeout, log);
        Err(RunnerError::Spawn(format!(
            "fixture mode needs the Playwright runner, not `{}`",
            self.name()
        )))
    }

    /// Tell the runner how many stacks run tests side by side, so it can keep
    /// their output apart.
    fn set_workers(&self, workers: u32) {
        let _ = workers;
    }
}

/// Remove ANSI escape sequences.
pub fn strip_ansi(s: &str) -> String {
    use std::sync::LazyLock;
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07").expect("valid regex")
    });
    RE.replace_all(s, "").into_owned()
}
