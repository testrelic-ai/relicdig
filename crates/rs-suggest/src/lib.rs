// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! Suggested tests: ask a model you choose for the end-to-end tests a run is
//! missing, and check its answer before anyone sees it.
//!
//! The flow: number the run's gaps ([`gaps`]), build the prompt
//! ([`prompt::build`]), send one streamed request ([`client::ask`]), check the
//! answer ([`check::check`]); if it is not valid suggestions JSON, ask once
//! more with the reason, then give up. Nothing here runs the drafts.

pub mod check;
pub mod client;
pub mod gaps;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
pub mod prompt;

use std::time::Instant;

use rs_config::AiSettings;
use rs_model::suggestions::{SuggestFailure, Usage};
use secrecy::SecretString;
use serde_json::{Value, json};

pub use check::{Checked, answer_schema, answer_schema_string, check};
pub use gaps::{Gap, gaps};
pub use prompt::{Prompt, PromptInput, TestFile};

/// Read the key from the variable named in `ai.api_key_env`. `Ok(None)` when
/// the provider takes no key.
pub fn read_key(s: &AiSettings) -> Result<Option<SecretString>, Box<SuggestFailure>> {
    let Some(var) = &s.api_key_env else {
        return Ok(None);
    };
    match std::env::var(var) {
        Ok(v) if !v.trim().is_empty() => Ok(Some(SecretString::from(v.trim().to_string()))),
        _ => Err(Box::new(SuggestFailure {
            kind: "key_missing".into(),
            status: None,
            code: None,
            message: format!("{var} is not set"),
            fix: "Set the variable named in `ai.api_key_env`, then run `relicstratum suggest`."
                .into(),
            request_id: None,
        })),
    }
}

pub struct Job<'a> {
    pub settings: &'a AiSettings,
    pub key: Option<SecretString>,
    pub prompt: &'a Prompt,
    pub gaps: &'a [Gap],
    pub run_id: &'a str,
}

/// What came of asking.
#[derive(Debug, Default)]
pub struct Outcome {
    pub checked: Option<Checked>,
    pub failure: Option<SuggestFailure>,
    pub usage: Option<Usage>,
    pub duration_ms: u64,
    /// The model that answered, when the provider said.
    pub model: Option<String>,
    /// Every raw answer, for `suggestions/response.json`.
    pub responses: Vec<Value>,
}

fn add_usage(total: &mut Option<Usage>, u: &Option<Usage>) {
    if let Some(u) = u {
        let t = total.get_or_insert_with(Usage::default);
        t.input_tokens += u.input_tokens;
        t.output_tokens += u.output_tokens;
    }
}

/// Ask, check, and ask once more if the answer was not usable.
pub async fn run(job: &Job<'_>) -> Outcome {
    let t0 = Instant::now();
    let mut out = Outcome::default();
    let session = format!("relicstratum-{}", job.run_id);
    let max = job.settings.max_suggestions;
    let mut retry: Option<(String, String)> = None;
    for attempt in 1..=2 {
        let call = client::Call {
            settings: job.settings,
            key: job.key.as_ref(),
            prompt: job.prompt,
            retry: retry.as_ref().map(|(a, b)| (a.as_str(), b.as_str())),
            session: &session,
            run_id: job.run_id,
        };
        let answer = match client::ask(&call).await {
            Ok(a) => a,
            Err(f) => {
                out.failure = Some(*f);
                break;
            }
        };
        add_usage(&mut out.usage, &answer.usage);
        out.model = answer.model.clone().or(out.model.take());
        out.responses.push(json!({
            "attempt": attempt, "model": answer.model, "request_id": answer.request_id,
            "truncated": answer.truncated, "usage": answer.usage, "text": answer.text,
        }));
        match check::check(&answer.text, job.gaps, max) {
            Ok(c) => {
                if c.suggestions.is_empty() && !c.dropped.is_empty() {
                    out.failure = Some(SuggestFailure {
                        kind: "all_dropped".into(),
                        status: None,
                        code: None,
                        message: format!(
                            "All {} suggestions pointed at gaps this run doesn't have",
                            c.dropped.len()
                        ),
                        fix: "Nothing is shown. The dropped suggestions are in `suggestions.json`."
                            .into(),
                        request_id: None,
                    });
                }
                out.checked = Some(c);
                break;
            }
            Err(why) if attempt == 1 => {
                tracing::debug!(%why, "answer was not usable; asking once more");
                let reason = if answer.truncated {
                    "it was cut off at the output limit before the JSON ended".to_string()
                } else {
                    why.clone()
                };
                let shorter = if answer.truncated {
                    " Keep it shorter: think less, and keep each test's code brief."
                } else {
                    ""
                };
                retry = Some((
                    answer.text.clone(),
                    format!(
                        "Your answer could not be used: {reason}. Reply again with only the JSON object {{\"suggestions\": [...]}} in the required shape, with no other text.{shorter}"
                    ),
                ));
            }
            Err(why) => {
                let (message, fix) = if answer.truncated {
                    (
                        "The answer was cut off before it finished, twice".to_string(),
                        "Lower `ai.max_suggestions`, or use a model with a larger output limit."
                            .to_string(),
                    )
                } else {
                    (
                        "The answer wasn't valid suggestions JSON, twice".to_string(),
                        "Try again, or pick a model that supports structured output. The raw answer is in `suggestions/response.json`.".to_string(),
                    )
                };
                tracing::debug!(%why, "second answer was not usable either");
                out.failure = Some(SuggestFailure {
                    kind: "invalid_answer".into(),
                    status: None,
                    code: None,
                    message,
                    fix,
                    request_id: answer.request_id,
                });
            }
        }
    }
    out.duration_ms = t0.elapsed().as_millis() as u64;
    out
}

#[cfg(test)]
mod tests;
