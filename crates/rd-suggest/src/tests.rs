// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

use std::collections::HashMap;
use std::path::Path;

use rd_config::{AiProvider, AiSend, AiSettings};
use rd_model::Results;
use rd_model::suggestions::Priority;
use serde_json::json;

use super::*;
use crate::mock::{MockServer, Reply};

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

fn results() -> Results {
    serde_json::from_str(include_str!("testdata/shop-node.results.json")).unwrap()
}

fn sources(r: &Results) -> HashMap<String, String> {
    r.files
        .iter()
        .map(|f| {
            let p = root().join("examples/shop-node").join(&f.path);
            (f.id.clone(), std::fs::read_to_string(p).unwrap())
        })
        .collect()
}

fn test_files() -> Vec<TestFile> {
    ["checkout.spec.js", "coupon.spec.js"]
        .iter()
        .map(|p| TestFile {
            path: p.to_string(),
            text: std::fs::read_to_string(root().join("examples/shop-node/tests").join(p)).ok(),
            titles: vec![format!("{p} test")],
        })
        .collect()
}

fn prompt_for(send: AiSend) -> (Vec<Gap>, Prompt) {
    let r = results();
    let g = gaps(&r);
    let src = sources(&r);
    let tf = test_files();
    let p = prompt::build(&PromptInput {
        results: &r,
        gaps: &g,
        sources: &src,
        test_files: &tf,
        send,
        max_suggestions: 10,
        base_url_env: Some("E2E_BASE_URL"),
        runner: Some("Playwright 1.61.1".into()),
    });
    (g, p)
}

fn settings(provider: AiProvider, base_url: &str) -> AiSettings {
    AiSettings {
        provider,
        model: provider.default_model().unwrap_or("mock-model").into(),
        api_key_env: provider.default_key_env().map(String::from),
        base_url: base_url.into(),
        send: AiSend::Snippets,
        max_suggestions: 10,
        timeout_s: 10,
    }
}

const ANSWER: &str = r#"{"suggestions": [
  {"title": "Unknown coupon code is rejected", "priority": "medium", "kind": "browser", "file": "coupon.spec.js", "new_file": false,
   "why": "Tests try a valid and an expired code, never an unknown one.", "code": "test('unknown coupon', async ({ page }) => {});", "gaps": ["g7"]},
  {"title": "Refund an order once, then reject a second refund", "priority": "high", "kind": "api", "file": "./refunds.spec.js", "new_file": true,
   "why": "No test calls POST /api/refunds.", "code": "const { test } = require('@playwright/test');\ntest('refund', async ({ request }) => {});\n", "gaps": ["g5", "G1", "g4"]},
  {"title": "Refund the same order twice in parallel", "priority": "low", "kind": "api", "file": "refunds.spec.js", "new_file": false,
   "why": "Races.", "code": "test('race', async () => {});", "gaps": ["g12"]}
]}"#;

#[test]
fn gaps_are_numbered_in_the_reports_order() {
    let g = gaps(&results());
    let got: Vec<String> = g
        .iter()
        .map(|g| {
            format!(
                "{} {} {} {}-{}",
                g.id, g.path, g.name, g.start_line, g.end_line
            )
        })
        .collect();
    insta::assert_snapshot!(got.join("\n"));
}

#[test]
fn snippets_prompt_numbers_gaps_and_shows_their_code() {
    let (g, p) = prompt_for(AiSend::Snippets);
    assert_eq!(g.len(), 9);
    assert!(p.system.contains("at most 10 tests"));
    assert!(
        p.user
            .contains("Tests: Playwright 1.61.1, JavaScript, CommonJS (`require`)")
    );
    assert!(p.user.contains(
        "## g1 · backend/src/checkout.js · function `refund()` · lines 35–45 · backend `api`"
    ));
    assert!(p.user.contains("35 | function refund({ orderId }) {"));
    assert!(
        p.user.contains("(inside g1, shown above)"),
        "nested gaps point at their parent"
    );
    assert!(
        p.user
            .contains("- POST /api/checkout: 2 requests (201, 402)")
    );
    assert!(
        p.user.contains("test('guest pays with card'"),
        "test files are sent whole"
    );
    assert_eq!(p.sent.gaps, 9);
    assert_eq!(p.sent.test_files, 2);
    assert_eq!(p.sent.routes, 2);
    assert_eq!(p.sent.bytes as usize, p.system.len() + p.user.len());
    assert!(p.markdown().contains("## System") && p.markdown().contains("## User"));
}

#[test]
fn outline_prompt_sends_no_code() {
    let (_, p) = prompt_for(AiSend::Outline);
    assert!(
        p.user
            .contains("## g1 · backend/src/checkout.js · function `refund()` · lines 35–45")
    );
    for code in [
        "orders.get(orderId)",
        "test('guest pays",
        "res.writeHead",
        "```",
    ] {
        assert!(!p.user.contains(code), "outline mode leaked `{code}`");
    }
    assert!(p.system.contains("not its code"));
}

#[test]
fn check_keeps_real_gaps_orders_by_priority_and_drops_the_rest() {
    let g = gaps(&results());
    let c = check::check(ANSWER, &g, 10).unwrap();
    assert_eq!(c.returned, 3);
    assert_eq!(c.suggestions.len(), 2);
    let first = &c.suggestions[0];
    assert_eq!((first.n, first.priority), (1, Priority::High));
    assert_eq!(first.file, "refunds.spec.js");
    assert_eq!(
        first.gaps,
        ["g1", "g4", "g5"],
        "ids are lower-cased and in gap order"
    );
    assert_eq!(c.suggestions[1].title, "Unknown coupon code is rejected");
    assert_eq!(c.dropped.len(), 1);
    assert_eq!(
        c.dropped[0].reason,
        "pointed at gap g12, but this run has only g1–g9"
    );

    let fenced = format!("Here you go:\n```json\n{ANSWER}\n```\n");
    assert_eq!(check::check(&fenced, &g, 10).unwrap().suggestions.len(), 2);
    let one = check::check(ANSWER, &g, 1).unwrap();
    assert_eq!(one.suggestions.len(), 1);
    assert!(
        one.dropped
            .iter()
            .any(|d| d.reason.contains("ai.max_suggestions"))
    );
    assert!(check::check("not json", &g, 10).is_err());
    let outside = ANSWER.replace("./refunds.spec.js", "../outside/refunds.spec.js");
    assert!(
        check::check(&outside, &g, 10)
            .unwrap()
            .dropped
            .iter()
            .any(|d| d.reason.contains("relative path"))
    );
}

#[test]
fn committed_answer_schema_matches() {
    let path = root().join("schema/suggestions.v1.json");
    let want = answer_schema_string();
    if std::env::var_os("RELICDIG_BLESS").is_some() {
        std::fs::write(&path, &want).unwrap();
    }
    let have = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    assert!(
        have == want,
        "schema/suggestions.v1.json is out of date; run `RELICDIG_BLESS=1 cargo test -p rd-suggest`"
    );
}

fn job<'a>(s: &'a AiSettings, p: &'a Prompt, g: &'a [Gap], key: Option<&str>) -> Job<'a> {
    Job {
        settings: s,
        key: key.map(|k| secrecy::SecretString::from(k.to_string())),
        prompt: p,
        gaps: g,
        run_id: "20261213T185735Z-82b2ef",
    }
}

#[tokio::test]
async fn ostra_gets_chat_completions_with_structured_output() {
    let server = MockServer::start(vec![Reply::openai_stream(ANSWER)]);
    let s = settings(AiProvider::Testrelic, &format!("{}/api/v1", server.url));
    let (g, p) = prompt_for(AiSend::Snippets);
    let out = run(&job(&s, &p, &g, Some("ostk_live_test"))).await;
    assert!(out.failure.is_none(), "{:?}", out.failure);
    let c = out.checked.unwrap();
    assert_eq!(c.suggestions.len(), 2);
    let u = out.usage.unwrap();
    assert_eq!((u.input_tokens, u.output_tokens), (6214, 3087));
    assert_eq!(out.model.as_deref(), Some("mock-model"));
    let reqs = server.requests();
    assert_eq!(reqs.len(), 1);
    let r = &reqs[0];
    assert_eq!(r.path, "/api/v1/chat/completions");
    assert_eq!(r.header("authorization"), Some("Bearer ostk_live_test"));
    assert_eq!(
        r.header("x-ostra-session"),
        Some("relicdig-20261213T185735Z-82b2ef")
    );
    let b = r.json();
    assert_eq!(b["model"], "ostra-pro");
    assert_eq!(b["stream"], true);
    assert_eq!(b["max_tokens"], 32768);
    assert_eq!(b["reasoning_effort"], "medium");
    assert_eq!(
        b["response_format"]["json_schema"]["schema"],
        answer_schema()
    );
    assert_eq!(b["messages"][0]["role"], "system");
    assert_eq!(out.responses.len(), 1);
}

#[tokio::test]
async fn claude_gets_messages_with_adaptive_thinking_and_fallbacks() {
    let server = MockServer::start(vec![Reply::anthropic_stream(ANSWER)]);
    let s = settings(AiProvider::Anthropic, &server.url);
    let (g, p) = prompt_for(AiSend::Snippets);
    let out = run(&job(&s, &p, &g, Some("sk-ant-test"))).await;
    assert!(out.failure.is_none(), "{:?}", out.failure);
    assert_eq!(out.checked.unwrap().suggestions.len(), 2);
    let u = out.usage.unwrap();
    assert_eq!((u.input_tokens, u.output_tokens), (5120, 2048));
    let r = &server.requests()[0];
    assert_eq!(r.path, "/v1/messages");
    assert_eq!(r.header("x-api-key"), Some("sk-ant-test"));
    assert_eq!(r.header("authorization"), None);
    assert_eq!(
        r.header("anthropic-version"),
        Some(client::ANTHROPIC_VERSION)
    );
    assert_eq!(
        r.header("anthropic-beta"),
        Some(client::ANTHROPIC_FALLBACK_BETA)
    );
    let b = r.json();
    assert_eq!(b["model"], "claude-opus-5-5");
    assert_eq!(b["thinking"], json!({ "type": "adaptive" }));
    assert_eq!(b["output_config"]["effort"], "high");
    assert_eq!(b["output_config"]["format"]["type"], "json_schema");
    assert_eq!(b["fallbacks"], "default");
    assert!(
        b["system"]
            .as_str()
            .unwrap()
            .contains("senior test engineer")
    );
    assert_eq!(b["messages"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_rejected_request_is_retried_plain_once() {
    let server = MockServer::start(vec![
        Reply::json(
            400,
            json!({ "error": { "message": "response_format is not supported", "type": "invalid_request_error" } }),
        ),
        Reply::openai_stream(ANSWER),
    ]);
    let mut s = settings(AiProvider::OpenaiCompatible, &format!("{}/v1", server.url));
    s.api_key_env = None;
    let (g, p) = prompt_for(AiSend::Snippets);
    let out = run(&job(&s, &p, &g, None)).await;
    assert!(out.failure.is_none(), "{:?}", out.failure);
    let reqs = server.requests();
    assert_eq!(reqs.len(), 2);
    assert!(reqs[0].json().get("response_format").is_some());
    let plain = reqs[1].json();
    assert!(plain.get("response_format").is_none() && plain.get("stream_options").is_none());
    assert_eq!(reqs[1].header("authorization"), None, "no key, no header");
}

#[tokio::test]
async fn spend_cap_is_explained() {
    let server = MockServer::start(vec![Reply {
        status: 402,
        headers: vec![
            ("content-type".into(), "application/json".into()),
            ("x-request-id".into(), "req_7Hc2e91".into()),
        ],
        body: json!({ "error": { "type": "spend_limit_reached", "scope": "key", "message": "cap", "request_id": "req_7Hc2e91" } }).to_string(),
    }]);
    let s = settings(AiProvider::Testrelic, &format!("{}/api/v1", server.url));
    let (g, p) = prompt_for(AiSend::Snippets);
    let out = run(&job(&s, &p, &g, Some("ostk_live_test"))).await;
    let f = out.failure.unwrap();
    assert_eq!((f.kind.as_str(), f.status), ("http", Some(402)));
    assert_eq!(f.code.as_deref(), Some("spend_limit_reached"));
    assert_eq!(f.message, "The API key's monthly spend cap is used up.");
    assert_eq!(
        f.fix,
        "Raise the cap or use another key, then run `relicdig suggest --run 20261213T185735Z-82b2ef`."
    );
    assert_eq!(f.request_id.as_deref(), Some("req_7Hc2e91"));
}

#[tokio::test]
async fn an_unusable_answer_is_asked_for_once_more_then_given_up() {
    let server = MockServer::start(vec![Reply::openai_stream("Sure! Here are some ideas.")]);
    let s = settings(AiProvider::Openrouter, &format!("{}/api/v1", server.url));
    let s = AiSettings {
        model: "vendor/model".into(),
        ..s
    };
    let (g, p) = prompt_for(AiSend::Snippets);
    let out = run(&job(&s, &p, &g, Some("or-key"))).await;
    let f = out.failure.unwrap();
    assert_eq!(f.kind, "invalid_answer");
    assert_eq!(f.message, "The answer wasn't valid suggestions JSON, twice");
    let reqs = server.requests();
    assert_eq!(reqs.len(), 2);
    let second = reqs[1].json();
    let msgs = second["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 4);
    assert_eq!(msgs[2]["role"], "assistant");
    assert!(
        msgs[3]["content"]
            .as_str()
            .unwrap()
            .contains("could not be used")
    );
    assert_eq!(reqs[0].header("x-title"), Some("RelicDig"));
    assert_eq!(out.responses.len(), 2);
}

#[tokio::test]
async fn all_dropped_is_a_failure_with_the_list_kept() {
    let only_bad = r#"{"suggestions":[{"title":"x","priority":"low","kind":"api","file":"a.spec.js","new_file":true,"why":"y","code":"test()","gaps":["g40"]}]}"#;
    let server = MockServer::start(vec![Reply::openai_stream(only_bad)]);
    let s = AiSettings {
        model: "m".into(),
        ..settings(AiProvider::Ollama, &format!("{}/v1", server.url))
    };
    let (g, p) = prompt_for(AiSend::Snippets);
    let out = run(&job(&s, &p, &g, None)).await;
    let f = out.failure.unwrap();
    assert_eq!(f.kind, "all_dropped");
    assert_eq!(out.checked.unwrap().dropped.len(), 1);
}

#[tokio::test]
async fn connect_failures_name_the_url() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let s = AiSettings {
        model: "m".into(),
        ..settings(AiProvider::Ollama, &format!("http://127.0.0.1:{port}/v1"))
    };
    let (g, p) = prompt_for(AiSend::Snippets);
    let f = run(&job(&s, &p, &g, None)).await.failure.unwrap();
    assert_eq!(f.kind, "connect");
    assert_eq!(
        f.message,
        format!("Couldn't connect to http://127.0.0.1:{port}/v1")
    );
    assert_eq!(f.fix, "Start Ollama, or fix `ai.base_url`.");
}

#[test]
fn a_missing_key_is_reported_by_name() {
    let mut s = settings(AiProvider::Testrelic, "https://example.invalid");
    s.api_key_env = Some("RELICDIG_TEST_SURELY_UNSET_KEY".into());
    let f = read_key(&s).unwrap_err();
    assert_eq!(f.kind, "key_missing");
    assert_eq!(f.message, "RELICDIG_TEST_SURELY_UNSET_KEY is not set");
    s.api_key_env = None;
    assert!(read_key(&s).unwrap().is_none());
}

#[test]
fn http_errors_are_put_in_words() {
    let f = client::http_failure(AiProvider::Openai, 401, "{}", None, "r1");
    assert_eq!(f.message, "The provider refused the key.");
    let f = client::http_failure(
        AiProvider::Ollama,
        404,
        r#"{"error":"model 'x' not found"}"#,
        None,
        "r1",
    );
    assert_eq!(f.message, "The provider doesn't know this model or URL.");
}

/// A file in two tiers (a Next.js module): its gaps are listed per tier, and
/// its code is shown once.
#[test]
fn a_file_in_two_tiers_is_shown_once() {
    let mut r = results();
    let mut copy = r
        .files
        .iter()
        .find(|f| f.path == "backend/src/checkout.js")
        .unwrap()
        .clone();
    copy.id = "f_copy".into();
    copy.backend = Some("next".into());
    copy.scope = Some("backend:next".into());
    for b in &mut copy.blocks {
        b.id = format!("{}_next", b.id);
    }
    for b in &mut copy.blocks {
        b.parent = b.parent.as_ref().map(|p| format!("{p}_next"));
    }
    r.files.push(copy);
    let g = gaps(&r);
    let refunds: Vec<&Gap> = g.iter().filter(|g| g.name == "refund()").collect();
    assert_eq!(refunds.len(), 2, "one gap per tier");
    let src = sources(&r);
    let p = prompt::build(&PromptInput {
        results: &r,
        gaps: &g,
        sources: &src,
        test_files: &test_files(),
        send: AiSend::Snippets,
        max_suggestions: 10,
        base_url_env: Some("E2E_BASE_URL"),
        runner: None,
    });
    // The copy with no coverage comes first (it has the most gaps); the
    // other tier's gap points at its code instead of repeating it.
    assert_eq!(
        p.user
            .matches("44 |   return { status: 200, body: { refunded: order.id } };")
            .count(),
        1
    );
    assert!(p.user.contains(&format!(
        "## {} · backend/src/checkout.js · function `refund()` · lines 35–45 · backend `api`\n\n(inside {}, shown above)",
        refunds[1].id, refunds[0].id
    )));
}
