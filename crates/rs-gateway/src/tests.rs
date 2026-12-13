// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::HeaderMap;
use axum::routing::any;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};

use super::*;

struct Fixture {
    gw: Gateway,
    _dir: tempfile::TempDir,
    seen: Arc<Mutex<Vec<(String, HeaderMap)>>>,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("frontend/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("index.html"), "<!doctype html><html><head><title>t</title></head><body><script src=\"api.js\"></script></body></html>").unwrap();
    std::fs::write(
        src.join("api.js"),
        "function load() {\n  return fetch('/api/items');\n}\nload();\n",
    )
    .unwrap();
    std::fs::write(src.join("styles.css"), "body{}").unwrap();

    // Fake backend that records what it receives.
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    let upstream = Router::new().fallback(any(move |req: axum::extract::Request| {
        let seen = seen2.clone();
        async move {
            seen.lock()
                .unwrap()
                .push((req.uri().to_string(), req.headers().clone()));
            "{\"ok\":true}"
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, upstream).await.unwrap();
    });

    let mut cfg = GatewayConfig::new("n0nce".into());
    cfg.serve = Some(ServeConfig {
        dir: src.clone(),
        index: "index.html".into(),
        source: "local".into(),
        source_dir: dir.path().to_path_buf(),
        root: src,
    });
    cfg.backends.push(BackendRoute {
        name: "api".into(),
        prefixes: vec!["/api".into()],
        upstream: upstream_addr,
    });
    let gw = Gateway::start(cfg).await.unwrap();
    Fixture {
        gw,
        _dir: dir,
        seen,
    }
}

async fn get(gw: &Gateway, path: &str) -> (u16, String) {
    request(gw, "GET", path, Bytes::new()).await
}

async fn request(gw: &Gateway, method: &str, path: &str, body: Bytes) -> (u16, String) {
    let client = proxy::client();
    let req = hyper::Request::builder()
        .method(method)
        .uri(format!("{}{path}", gw.url()))
        .header("content-type", "application/json")
        .body(Full::new(body))
        .unwrap();
    let resp = client.request(req).await.unwrap();
    let status = resp.status().as_u16();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn html_gets_the_prelude_and_js_gets_counters() {
    let f = fixture().await;
    let (status, html) = get(&f.gw, "/").await;
    assert_eq!(status, 200);
    assert!(
        html.contains("<head><script>/* RelicStratum prelude (MIT) */"),
        "{html}"
    );
    assert!(html.contains("/__relicstratum/n0nce/hits"));
    let (status, js) = get(&f.gw, "/api.js").await;
    assert_eq!(status, 200);
    assert!(js.contains("function load() {__rs(0,0);"), "{js}");
}

#[tokio::test]
async fn api_prefix_matches_whole_segments_only() {
    // Lesson 1: `/api` must not swallow the frontend's own `/api.js`.
    let f = fixture().await;
    let (_, js) = get(&f.gw, "/api.js").await;
    assert!(js.contains("__rs("));
    assert!(f.seen.lock().unwrap().is_empty());
    let (status, body) = get(&f.gw, "/api/items?x=1").await;
    assert_eq!(status, 200);
    assert_eq!(body, "{\"ok\":true}");
    assert_eq!(f.seen.lock().unwrap()[0].0, "/api/items?x=1");
}

#[tokio::test]
async fn backend_requests_carry_trace_context_and_are_recorded() {
    let f = fixture().await;
    let trace = f.gw.open_window("t_abc");
    let (status, _) = request(&f.gw, "POST", "/api/checkout", Bytes::from_static(b"{}")).await;
    assert_eq!(status, 200);
    let w = f.gw.close_window();
    assert_eq!(w.test_id, "t_abc");
    assert_eq!(w.requests.len(), 1);
    let r = &w.requests[0];
    assert_eq!(
        (
            r.method.as_str(),
            r.path.as_str(),
            r.status,
            r.backend.as_str()
        ),
        ("POST", "/api/checkout", 200, "api")
    );
    assert!(r.traceparent.starts_with(&format!("00-{trace}-")) && r.traceparent.ends_with("-01"));
    let seen = f.seen.lock().unwrap();
    let headers = &seen[0].1;
    assert_eq!(
        headers.get("traceparent").unwrap().to_str().unwrap(),
        r.traceparent
    );
    assert_eq!(headers.get("x-relicstratum-test").unwrap(), "t_abc");
}

#[tokio::test]
async fn hits_map_to_block_ids_and_need_the_nonce() {
    let f = fixture().await;
    get(&f.gw, "/api.js").await; // registers file 0
    f.gw.open_window("t_1");
    let (status, _) = request(
        &f.gw,
        "POST",
        "/__relicstratum/n0nce/hits",
        Bytes::from_static(b"[[0,0],[9,9]]"),
    )
    .await;
    assert_eq!(status, 204);
    let (status, _) = request(
        &f.gw,
        "POST",
        "/__relicstratum/wrong/hits",
        Bytes::from_static(b"[[0,0]]"),
    )
    .await;
    assert_eq!(status, 404);
    let w = f.gw.close_window();
    assert_eq!(w.hits.len(), 1);
    assert!(w.hits.iter().next().unwrap().starts_with("b_"));
    // no window open: counted and dropped
    request(
        &f.gw,
        "POST",
        "/__relicstratum/n0nce/hits",
        Bytes::from_static(b"[[0,0]]"),
    )
    .await;
    assert_eq!(f.gw.between_tests_hits(), 1);
}

#[tokio::test]
async fn unreachable_backend_is_a_502_and_recorded() {
    let mut cfg = GatewayConfig::new("n".into());
    let dead = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    cfg.backends.push(BackendRoute {
        name: "api".into(),
        prefixes: vec!["/api".into()],
        upstream: dead,
    });
    let gw = Gateway::start(cfg).await.unwrap();
    gw.open_window("t");
    let (status, _) = get(&gw, "/api/x").await;
    assert_eq!(status, 502);
    assert_eq!(gw.close_window().requests[0].status, 502);
    assert_eq!(gw.activity().inflight, 0);
}
