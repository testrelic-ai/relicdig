// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! `suggestions.json`: the missing tests a model proposed for one run.
//!
//! Written by `relicstratum suggest` (and `run --suggest`) next to
//! `results.json`, and baked into the HTML report. The report never calls a
//! model itself.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Current `suggestions.json` version.
pub const SUGGESTIONS_VERSION: u32 = 1;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SuggestStatus {
    Ok,
    Failed,
}

#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    High,
    Medium,
    Low,
}

impl Priority {
    pub fn as_str(self) -> &'static str {
        match self {
            Priority::High => "high",
            Priority::Medium => "medium",
            Priority::Low => "low",
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum SuggestionKind {
    /// Drives the page (`page` fixture).
    Browser,
    /// Calls the backend through the gateway (`request` fixture).
    Api,
}

impl SuggestionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SuggestionKind::Browser => "browser",
            SuggestionKind::Api => "api",
        }
    }
}

/// One unreached block, as numbered in the prompt.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct GapRef {
    /// `g1`, `g2`, … in the order the prompt listed them.
    pub id: String,
    /// File ID from `results.json`.
    pub file: String,
    /// Block ID from `results.json`.
    pub block: String,
}

/// A missing test the model proposed and RelicStratum checked.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    /// 1-based position after sorting by priority and gain.
    pub n: u32,
    pub title: String,
    pub priority: Priority,
    pub kind: SuggestionKind,
    /// Where the test belongs, relative to the e2e root.
    pub file: String,
    pub new_file: bool,
    pub why: String,
    /// The draft test, as the model wrote it. Never run by RelicStratum.
    pub code: String,
    /// Gap IDs this test would reach; every one is a real gap of the run.
    pub gaps: Vec<String>,
}

/// A suggestion RelicStratum did not keep, and why.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct Dropped {
    pub title: String,
    pub reason: String,
    #[serde(default)]
    pub gaps: Vec<String>,
}

/// What went to the model.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq, Eq)]
pub struct Sent {
    pub gaps: u32,
    pub test_files: u32,
    pub routes: u32,
    pub bytes: u64,
}

/// Token counts the provider reported.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// Why suggestions failed, written for the person reading the report.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct SuggestFailure {
    /// `key_missing`, `http`, `connect`, `timeout`, `invalid_answer`, `refused`, `all_dropped`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// The provider's error type, e.g. `spend_limit_reached`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub message: String,
    pub fix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// `suggestions.json`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct SuggestionsFile {
    pub version: u32,
    pub run_id: String,
    pub status: SuggestStatus,
    /// `testrelic`, `anthropic`, `openai`, `ollama`, `openrouter`, `openai-compatible`.
    pub provider: String,
    pub model: String,
    /// Friendly model name, e.g. `Ostra Pro`.
    pub model_name: String,
    /// API root the request went to (never includes a key).
    pub base_url: String,
    pub generated_at: String,
    pub duration_ms: u64,
    /// `snippets` or `outline`.
    pub send: String,
    pub sent: Sent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// How many suggestions the model returned before checking.
    #[serde(default)]
    pub returned: u32,
    pub gaps: Vec<GapRef>,
    pub suggestions: Vec<Suggestion>,
    #[serde(default)]
    pub dropped: Vec<Dropped>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<SuggestFailure>,
}

/// A friendly name for a model ID: `ostra-pro` → `Ostra Pro`,
/// `claude-opus-5-5` → `Claude Opus 5.5`; anything else unchanged.
pub fn model_display_name(model: &str) -> String {
    match model {
        "ostra-pro" => return "Ostra Pro".into(),
        "ostra-lite" => return "Ostra Decision".into(),
        _ => {}
    }
    if let Some(rest) = model.strip_prefix("claude-") {
        let parts: Vec<&str> = rest.split('-').collect();
        let digits: Vec<&str> = parts
            .iter()
            .copied()
            .skip_while(|p| !p.chars().all(|c| c.is_ascii_digit()))
            .collect();
        let words: Vec<String> = parts
            .iter()
            .take(parts.len() - digits.len())
            .map(|w| {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default()
            })
            .collect();
        if !words.is_empty()
            && !digits.is_empty()
            && digits.len() <= 2
            && digits
                .iter()
                .all(|d| d.len() <= 2 && d.chars().all(|c| c.is_ascii_digit()))
        {
            return format!("Claude {} {}", words.join(" "), digits.join("."));
        }
    }
    model.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_model_names() {
        assert_eq!(model_display_name("ostra-pro"), "Ostra Pro");
        assert_eq!(model_display_name("claude-opus-5-5"), "Claude Opus 5.5");
        assert_eq!(model_display_name("claude-sonnet-5"), "Claude Sonnet 5");
        assert_eq!(model_display_name("claude-haiku-4-5"), "Claude Haiku 4.5");
        assert_eq!(
            model_display_name("claude-3-5-sonnet-20241022"),
            "claude-3-5-sonnet-20241022"
        );
        assert_eq!(model_display_name("llama3.1:8b"), "llama3.1:8b");
    }
}
