// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! One streamed request to the provider, in one of two wire formats:
//! OpenAI Chat Completions (Ostra, OpenAI, OpenRouter, Ollama, any
//! OpenAI-compatible router) or Anthropic Messages (Claude).
//!
//! Plain HTTPS through reqwest: no SDKs. The key comes from the caller (read
//! from the variable named in `ai.api_key_env`) and is only ever put in a
//! request header.

use std::time::Duration;

use rs_config::{AiProvider, AiSettings};
use rs_model::suggestions::{SuggestFailure, Usage};
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};

use crate::check::answer_schema;
use crate::prompt::Prompt;

/// Anthropic API version header.
pub const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Beta header for server-side refusal fallbacks.
pub const ANTHROPIC_FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
/// Longest a whole call may take, whatever `ai.timeout` says.
const HARD_CAP: Duration = Duration::from_secs(20 * 60);

/// What the provider answered.
#[derive(Debug, Clone, Default)]
pub struct Answer {
    pub text: String,
    pub usage: Option<Usage>,
    pub request_id: Option<String>,
    /// The model that answered, when the provider said.
    pub model: Option<String>,
    /// The answer stopped at the output limit.
    pub truncated: bool,
}

/// One request: the prompt, plus the model's earlier answer and a correction
/// when asking a second time.
pub struct Call<'a> {
    pub settings: &'a AiSettings,
    pub key: Option<&'a SecretString>,
    pub prompt: &'a Prompt,
    pub retry: Option<(&'a str, &'a str)>,
    /// Sent as `x-ostra-session` to Ostra, so a retry reuses the warm replica.
    pub session: &'a str,
    /// For messages that tell the user what to run next.
    pub run_id: &'a str,
}

fn failure(kind: &str, message: String, fix: String) -> Box<SuggestFailure> {
    Box::new(SuggestFailure {
        kind: kind.into(),
        status: None,
        code: None,
        message,
        fix,
        request_id: None,
    })
}

fn is_anthropic(p: AiProvider) -> bool {
    p == AiProvider::Anthropic
}

/// Claude models that take adaptive thinking and `output_config.effort`.
fn claude_current(model: &str) -> bool {
    [
        "claude-opus-5",
        "claude-sonnet-5",
        "claude-fable-5",
        "claude-mythos-5",
        "claude-haiku-5",
        "claude-opus-4-8",
        "claude-opus-4-7",
        "claude-opus-4-6",
        "claude-sonnet-4-6",
    ]
    .iter()
    .any(|p| model.starts_with(p))
}

/// Claude models with server-side refusal fallbacks.
fn claude_fallbacks(model: &str) -> bool {
    [
        "claude-fable-5-2",
        "claude-fable-5-1",
        "claude-opus-5-5",
        "claude-opus-5",
        "claude-sonnet-5-5",
    ]
    .contains(&model)
}

fn endpoint(s: &AiSettings) -> String {
    let base = s.base_url.trim_end_matches('/');
    if is_anthropic(s.provider) {
        if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        }
    } else {
        format!("{base}/chat/completions")
    }
}

/// The request body. `plain` leaves out everything a strict or older server
/// might reject (structured output, usage options, thinking settings).
pub fn body(call: &Call<'_>, plain: bool) -> Value {
    let s = call.settings;
    let p = call.prompt;
    if is_anthropic(s.provider) {
        let mut messages = vec![json!({ "role": "user", "content": p.user })];
        if let Some((prev, fix)) = call.retry {
            messages.push(json!({ "role": "assistant", "content": prev }));
            messages.push(json!({ "role": "user", "content": fix }));
        }
        let mut b = json!({
            "model": s.model,
            "max_tokens": 32000,
            "stream": true,
            "system": p.system,
            "messages": messages,
        });
        if !plain {
            let mut oc = json!({ "format": { "type": "json_schema", "schema": answer_schema() } });
            if claude_current(&s.model) {
                b["thinking"] = json!({ "type": "adaptive" });
                oc["effort"] = json!("high");
            }
            b["output_config"] = oc;
            if claude_fallbacks(&s.model) {
                b["fallbacks"] = json!("default");
            }
        }
        b
    } else {
        let mut messages = vec![
            json!({ "role": "system", "content": p.system }),
            json!({ "role": "user", "content": p.user }),
        ];
        if let Some((prev, fix)) = call.retry {
            messages.push(json!({ "role": "assistant", "content": prev }));
            messages.push(json!({ "role": "user", "content": fix }));
        }
        let mut b = json!({ "model": s.model, "messages": messages, "stream": true });
        let max = if s.provider == AiProvider::Testrelic {
            32768
        } else {
            16000
        };
        if s.provider == AiProvider::Openai && !plain {
            b["max_completion_tokens"] = json!(max);
        } else {
            b["max_tokens"] = json!(max);
        }
        if !plain {
            b["stream_options"] = json!({ "include_usage": true });
            b["response_format"] = json!({
                "type": "json_schema",
                "json_schema": { "name": "suggestions", "strict": true, "schema": answer_schema() }
            });
            if s.provider == AiProvider::Testrelic {
                b["reasoning_effort"] = json!("medium");
            }
        }
        b
    }
}

fn request(client: &reqwest::Client, call: &Call<'_>, body: &Value) -> reqwest::RequestBuilder {
    let s = call.settings;
    let mut r = client
        .post(endpoint(s))
        .header("content-type", "application/json")
        .header("accept", "text/event-stream")
        .json(body);
    if is_anthropic(s.provider) {
        r = r.header("anthropic-version", ANTHROPIC_VERSION);
        if body.get("fallbacks").is_some() {
            r = r.header("anthropic-beta", ANTHROPIC_FALLBACK_BETA);
        }
        if let Some(k) = call.key {
            r = r.header("x-api-key", k.expose_secret());
        }
    } else if let Some(k) = call.key {
        r = r.header("authorization", format!("Bearer {}", k.expose_secret()));
    }
    match s.provider {
        AiProvider::Testrelic => r = r.header("x-ostra-session", call.session),
        AiProvider::Openrouter => {
            r = r.header("x-title", "RelicStratum").header(
                "http-referer",
                "https://github.com/testrelic-ai/relicstratum",
            );
        }
        _ => {}
    }
    r
}

fn request_id(h: &reqwest::header::HeaderMap) -> Option<String> {
    ["request-id", "x-request-id"]
        .iter()
        .find_map(|n| h.get(*n))
        .and_then(|v| v.to_str().ok())
        .map(String::from)
}

/// Turn an HTTP error into words for the report.
pub fn http_failure(
    provider: AiProvider,
    status: u16,
    body: &str,
    request_id: Option<String>,
    run_id: &str,
) -> SuggestFailure {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let err = &v["error"];
    let code = err["type"]
        .as_str()
        .or_else(|| err["code"].as_str())
        .map(String::from);
    let provider_msg = err["message"]
        .as_str()
        .or_else(|| err.as_str())
        .or_else(|| v["message"].as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    let again = format!("relicstratum suggest --run {run_id}");
    let local = matches!(provider, AiProvider::Ollama | AiProvider::OpenaiCompatible);
    let (message, fix) = match (status, code.as_deref()) {
        (401, _) => (
            "The provider refused the key.".to_string(),
            "Check the key belongs to this provider and hasn't expired or been revoked."
                .to_string(),
        ),
        (403, _) => (
            format!(
                "The provider refused this key{}.",
                if provider_msg.is_empty() {
                    String::new()
                } else {
                    format!(": {provider_msg}")
                }
            ),
            "Check the key's access level and IP allowlist.".to_string(),
        ),
        (402, Some("spend_limit_reached")) => (
            if err["scope"].as_str() == Some("org") {
                "The workspace's monthly spend limit is used up.".to_string()
            } else {
                "The API key's monthly spend cap is used up.".to_string()
            },
            format!("Raise the cap or use another key, then run `{again}`."),
        ),
        (402, Some("insufficient_balance")) => (
            "Your balance doesn't cover this request.".to_string(),
            format!("Top up your balance, then run `{again}`."),
        ),
        (402, _) => (
            if provider_msg.is_empty() {
                "The provider wants payment before it answers.".to_string()
            } else {
                provider_msg.clone()
            },
            format!("Check your plan or balance, then run `{again}`."),
        ),
        (404, _) => (
            "The provider doesn't know this model or URL.".to_string(),
            "Check `ai.model` and `ai.base_url`.".to_string(),
        ),
        (413, _) => (
            "The prompt is too large for the provider.".to_string(),
            "Set `ai.send: outline`, or close the largest gaps first.".to_string(),
        ),
        (429, _) => (
            "The provider is rate limiting this key.".to_string(),
            format!("Wait a minute, then run `{again}`."),
        ),
        (400 | 422, _) => (
            if provider_msg.is_empty() {
                "The provider rejected the request.".to_string()
            } else {
                format!("The provider rejected the request: {provider_msg}")
            },
            if local {
                "Check `ai.model`, and that the endpoint speaks OpenAI Chat Completions."
                    .to_string()
            } else {
                "Check `ai.model`.".to_string()
            },
        ),
        _ => (
            format!("The provider had an error ({status})."),
            format!("Try again later with `{again}`."),
        ),
    };
    SuggestFailure {
        kind: "http".into(),
        status: Some(status),
        code,
        message,
        fix,
        request_id: request_id.or_else(|| err["request_id"].as_str().map(String::from)),
    }
}

fn connect_failure(call: &Call<'_>, e: &reqwest::Error) -> Box<SuggestFailure> {
    let s = call.settings;
    if e.is_timeout() {
        return failure(
            "timeout",
            format!("No answer within {} s", s.timeout_s),
            "Raise `ai.timeout`, or lower `ai.max_suggestions`.".into(),
        );
    }
    let fix = match s.provider {
        AiProvider::Ollama => "Start Ollama, or fix `ai.base_url`.".to_string(),
        AiProvider::OpenaiCompatible => "Start your gateway, or fix `ai.base_url`.".to_string(),
        _ => "Check your network or proxy settings, then try again.".to_string(),
    };
    failure(
        "connect",
        format!("Couldn't connect to {}", s.base_url),
        fix,
    )
}

/// Accumulates a streamed answer, in either wire format.
#[derive(Default)]
struct Stream {
    anthropic: bool,
    /// Bytes not yet split into events (CRs removed). Kept as bytes so a
    /// character split across chunks is decoded whole.
    buf: Vec<u8>,
    answer: Answer,
    usage_in: Option<u64>,
    usage_out: Option<u64>,
    done: bool,
    failed: Option<SuggestFailure>,
}

impl Stream {
    fn push(&mut self, bytes: &[u8], provider: AiProvider, run_id: &str) {
        self.buf.extend(bytes.iter().filter(|b| **b != b'\r'));
        while let Some(end) = self.buf.windows(2).position(|w| w == b"\n\n") {
            let event_bytes: Vec<u8> = self.buf.drain(..end + 2).collect();
            let event = String::from_utf8_lossy(&event_bytes[..end]).into_owned();
            let data: Vec<&str> = event
                .lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .map(str::trim_start)
                .collect();
            if data.is_empty() {
                continue;
            }
            let data = data.join("\n");
            if data.trim() == "[DONE]" {
                self.done = true;
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&data) else {
                continue;
            };
            self.event(&v, provider, run_id);
        }
    }

    fn event(&mut self, v: &Value, provider: AiProvider, run_id: &str) {
        if v["error"].is_object() || v["type"] == "error" {
            let body = json!({ "error": v["error"].clone() }).to_string();
            self.failed = Some(http_failure(provider, 500, &body, None, run_id));
            let f = self.failed.as_mut().expect("just set");
            f.status = None;
            let msg = v["error"]["message"].as_str().unwrap_or("the stream broke");
            f.message = format!("The provider stopped the answer: {msg}");
            return;
        }
        if self.anthropic {
            match v["type"].as_str().unwrap_or_default() {
                "message_start" => {
                    let m = &v["message"];
                    if let Some(n) = m["usage"]["input_tokens"].as_u64() {
                        self.usage_in = Some(n);
                    }
                    if let Some(n) = m["usage"]["output_tokens"].as_u64() {
                        self.usage_out = Some(n);
                    }
                    if let Some(model) = m["model"].as_str() {
                        self.answer.model = Some(model.to_string());
                    }
                }
                "content_block_delta" => {
                    if v["delta"]["type"] == "text_delta" {
                        if let Some(t) = v["delta"]["text"].as_str() {
                            self.answer.text.push_str(t);
                        }
                    }
                }
                "message_delta" => {
                    match v["delta"]["stop_reason"].as_str() {
                        Some("max_tokens") => self.answer.truncated = true,
                        Some("refusal") => {
                            self.failed = Some(*failure(
                                "refused",
                                "The model declined to answer (refusal).".into(),
                                "Try again, or use another model.".into(),
                            ));
                        }
                        _ => {}
                    }
                    if let Some(n) = v["usage"]["output_tokens"].as_u64() {
                        self.usage_out = Some(n);
                    }
                    if let Some(n) = v["usage"]["input_tokens"].as_u64() {
                        self.usage_in = Some(n);
                    }
                }
                "message_stop" => self.done = true,
                _ => {}
            }
        } else {
            if let Some(model) = v["model"].as_str() {
                self.answer.model = Some(model.to_string());
            }
            if let Some(choices) = v["choices"].as_array() {
                for c in choices {
                    if let Some(t) = c["delta"]["content"].as_str() {
                        self.answer.text.push_str(t);
                    } else if let Some(t) = c["message"]["content"].as_str() {
                        self.answer.text.push_str(t);
                    }
                    if c["finish_reason"] == "length" {
                        self.answer.truncated = true;
                    }
                }
            }
            if v["usage"].is_object() {
                self.usage_in = v["usage"]["prompt_tokens"].as_u64().or(self.usage_in);
                self.usage_out = v["usage"]["completion_tokens"].as_u64().or(self.usage_out);
            }
        }
    }

    /// A whole (non-streamed) JSON response.
    fn whole(&mut self, v: &Value, provider: AiProvider, run_id: &str) {
        if self.anthropic {
            if let Some(content) = v["content"].as_array() {
                for b in content.iter().filter(|b| b["type"] == "text") {
                    self.answer
                        .text
                        .push_str(b["text"].as_str().unwrap_or_default());
                }
            }
            match v["stop_reason"].as_str() {
                Some("max_tokens") => self.answer.truncated = true,
                Some("refusal") => {
                    self.failed = Some(*failure(
                        "refused",
                        "The model declined to answer (refusal).".into(),
                        "Try again, or use another model.".into(),
                    ));
                }
                _ => {}
            }
            self.usage_in = v["usage"]["input_tokens"].as_u64();
            self.usage_out = v["usage"]["output_tokens"].as_u64();
            self.answer.model = v["model"].as_str().map(String::from);
        } else {
            self.event(v, provider, run_id);
        }
        self.done = true;
    }

    fn finish(mut self) -> Result<Answer, Box<SuggestFailure>> {
        if let Some(f) = self.failed {
            return Err(Box::new(f));
        }
        if self.usage_in.is_some() || self.usage_out.is_some() {
            self.answer.usage = Some(Usage {
                input_tokens: self.usage_in.unwrap_or(0),
                output_tokens: self.usage_out.unwrap_or(0),
            });
        }
        Ok(self.answer)
    }
}

fn client(s: &AiSettings) -> Result<reqwest::Client, Box<SuggestFailure>> {
    // reqwest is built without a default crypto provider; install ring once
    // (a no-op when the CLI already did). See docs/decisions/0002.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .user_agent(concat!("relicstratum/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(s.timeout_s.min(30)))
        .read_timeout(Duration::from_secs(s.timeout_s))
        .build()
        .map_err(|e| {
            failure(
                "connect",
                format!("Couldn't set up the HTTP client: {e}"),
                "Report this at https://github.com/testrelic-ai/relicstratum/issues.".into(),
            )
        })
}

/// Send one call and read the whole streamed answer.
pub async fn ask(call: &Call<'_>) -> Result<Answer, Box<SuggestFailure>> {
    let s = call.settings;
    let client = client(s)?;
    let work = async {
        let mut plain = false;
        let mut waits = 0;
        loop {
            let body = body(call, plain);
            tracing::debug!(url = %endpoint(s), plain, "asking the model");
            let resp = request(&client, call, &body)
                .send()
                .await
                .map_err(|e| connect_failure(call, &e))?;
            let status = resp.status().as_u16();
            let rid = request_id(resp.headers());
            if !(200..300).contains(&status) {
                let retry_after = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.trim().parse::<u64>().ok());
                let text = resp.text().await.unwrap_or_default();
                if matches!(status, 400 | 422) && !plain {
                    // Some servers reject structured output or usage options:
                    // ask once more with the plainest request.
                    tracing::debug!(status, "provider rejected the full request; retrying plain");
                    plain = true;
                    continue;
                }
                if matches!(status, 429 | 503 | 529) && waits < 2 {
                    if let Some(secs) = retry_after.filter(|s| *s <= 60) {
                        waits += 1;
                        tokio::time::sleep(Duration::from_secs(secs.max(1))).await;
                        continue;
                    }
                }
                return Err(Box::new(http_failure(
                    s.provider,
                    status,
                    &text,
                    rid,
                    call.run_id,
                )));
            }
            let sse = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|c| c.contains("event-stream"));
            let mut st = Stream {
                anthropic: is_anthropic(s.provider),
                ..Stream::default()
            };
            st.answer.request_id = rid;
            if sse {
                let mut resp = resp;
                loop {
                    match resp.chunk().await {
                        Ok(Some(bytes)) => st.push(&bytes, s.provider, call.run_id),
                        Ok(None) => break,
                        Err(e) => return Err(connect_failure(call, &e)),
                    }
                    if st.failed.is_some() {
                        break;
                    }
                }
                // A final event without the blank line after it.
                if st.buf.iter().any(|b| !b.is_ascii_whitespace()) {
                    st.push(b"\n\n", s.provider, call.run_id);
                }
            } else {
                let text = resp.text().await.map_err(|e| connect_failure(call, &e))?;
                let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                st.whole(&v, s.provider, call.run_id);
            }
            return st.finish();
        }
    };
    match tokio::time::timeout(HARD_CAP, work).await {
        Ok(r) => r,
        Err(_) => Err(failure(
            "timeout",
            format!("No full answer within {} minutes", HARD_CAP.as_secs() / 60),
            "Lower `ai.max_suggestions`, or use a faster model.".into(),
        )),
    }
}
