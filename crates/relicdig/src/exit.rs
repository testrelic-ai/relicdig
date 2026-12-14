// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Exit codes.

use std::fmt;

/// The documented exit codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Code {
    Success = 0,
    /// One or more tests failed (when `--fail-on` includes `tests`).
    TestsFailed = 1,
    /// Usage or config error.
    Usage = 2,
    /// A tool, browser, port or credential is missing.
    Environment = 3,
    /// A coverage threshold was not met.
    Threshold = 4,
    /// A collector or the gateway failed during the run.
    Collector = 5,
    Interrupted = 130,
}

impl Code {
    pub fn as_i32(self) -> i32 {
        self as i32
    }
}

/// An error that carries its exit code.
#[derive(Debug)]
pub struct Fail {
    pub code: Code,
    pub message: String,
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Fail {}

pub fn fail(code: Code, message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Fail {
        code,
        message: message.into(),
    })
}

/// Usage error for a command that a later milestone delivers.
pub fn not_yet(what: &str, milestone: &str) -> anyhow::Error {
    fail(
        Code::Usage,
        format!(
            "{what} is not available in this build yet; it arrives in milestone {milestone} of the v1 build plan"
        ),
    )
}

/// The exit code for an error.
pub fn code_of(err: &anyhow::Error) -> Code {
    for cause in err.chain() {
        if let Some(f) = cause.downcast_ref::<Fail>() {
            return f.code;
        }
        if cause.downcast_ref::<rd_config::ConfigError>().is_some() {
            return Code::Usage;
        }
        if let Some(g) = cause.downcast_ref::<rd_git::Error>() {
            return match g {
                // A repository or ref that does not exist is a config error.
                rd_git::Error::Usage(_) | rd_git::Error::NotFound { .. } => Code::Usage,
                _ => Code::Environment,
            };
        }
    }
    Code::Environment
}
