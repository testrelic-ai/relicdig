// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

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
        html.contains("<head><script>/* RelicDig prelude (MIT) */"),
        "{html}"
    );
    assert!(html.contains("/__relicdig/n0nce/hits"));
    let (status, js) = get(&f.gw, "/api.js").await;
    assert_eq!(status, 200);
    assert!(js.contains("function load() {__rd(0,0);"), "{js}");
}

#[tokio::test]
async fn api_prefix_matches_whole_segments_only() {
    // Lesson 1: `/api` must not swallow the frontend's own `/api.js`.
    let f = fixture().await;
    let (_, js) = get(&f.gw, "/api.js").await;
    assert!(js.contains("__rd("));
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
    assert_eq!(headers.get("x-relicdig-test").unwrap(), "t_abc");
}

#[tokio::test]
async fn hits_map_to_block_ids_and_need_the_nonce() {
    let f = fixture().await;
    get(&f.gw, "/api.js").await; // registers file 0
    f.gw.open_window("t_1");
    let (status, _) = request(
        &f.gw,
        "POST",
        "/__relicdig/n0nce/hits",
        Bytes::from_static(b"[[0,0],[9,9]]"),
    )
    .await;
    assert_eq!(status, 204);
    let (status, _) = request(
        &f.gw,
        "POST",
        "/__relicdig/wrong/hits",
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
        "/__relicdig/n0nce/hits",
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

// ---- proxy mode -------------------------------------------------------------

/// Original TypeScript under the frontend root.
const APP_TS: &str = "export function pay(n: number): number {\n  if (!n) {\n    return 0;\n  }\n  return n * 2;\n}\n";
/// What a dev server would send for it: types stripped, same lines and columns
/// up to the probes.
const APP_JS: &str =
    "export function pay(n) {\n  if (!n) {\n    return 0;\n  }\n  return n * 2;\n}\n";

fn vlq(out: &mut String, v: i64) {
    const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut n = if v < 0 { ((-v) << 1) | 1 } else { v << 1 };
    loop {
        let mut d = n & 31;
        n >>= 5;
        if n > 0 {
            d |= 32;
        }
        out.push(B64[d as usize] as char);
        if n == 0 {
            break;
        }
    }
}

/// A map where every line's first code column maps to the same place.
fn identity_map(js: &str, source: &str) -> String {
    identity_map_of(js, source, APP_TS)
}

/// [`identity_map`] with `content` as the source's `sourcesContent`.
fn identity_map_of(js: &str, source: &str, content: &str) -> String {
    let mut mappings = String::new();
    let mut prev_line = 0i64;
    let mut prev_col = 0i64;
    for (i, line) in js.lines().enumerate() {
        if i > 0 {
            mappings.push(';');
        }
        let col = (line.len() - line.trim_start().len()) as i64;
        if line.trim().is_empty() {
            continue;
        }
        vlq(&mut mappings, col);
        vlq(&mut mappings, 0);
        vlq(&mut mappings, i as i64 - prev_line);
        vlq(&mut mappings, col - prev_col);
        prev_line = i as i64;
        prev_col = col;
    }
    serde_json::json!({
        "version": 3, "sources": [source], "sourcesContent": [content], "names": [], "mappings": mappings
    })
    .to_string()
}

struct ProxyFixture {
    gw: Gateway,
    nonce: String,
    originals: Arc<Originals>,
    _dir: tempfile::TempDir,
}

async fn proxy_fixture(keep_maps: bool) -> ProxyFixture {
    use axum::http::header;
    use axum::response::IntoResponse;
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("web/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("app.ts"), APP_TS).unwrap();
    let scanned =
        rd_scan::scan_source("web", "src/app.ts", rd_scan::Lang::TypeScript, APP_TS).unwrap();
    let originals = Arc::new(Originals::new(vec![(
        src.join("app.ts"),
        scanned,
        APP_TS.to_string(),
    )]));

    let inline = format!(
        "{APP_JS}//# sourceMappingURL=data:application/json;base64,{}\n",
        rd_srcmap::base64_encode(identity_map(APP_JS, "app.ts").as_bytes())
    );
    let external = format!("{APP_JS}//# sourceMappingURL=ext.js.map\n");
    let map = identity_map(APP_JS, "/src/app.ts");
    // Turbopack-style: an index map with a `[project]` source.
    let indexed = format!("{APP_JS}//# sourceMappingURL=idx.js.map\n");
    let index_map = serde_json::json!({
        "version": 3,
        "sources": [],
        "sections": [{
            "offset": { "line": 0, "column": 0 },
            "map": serde_json::from_str::<serde_json::Value>(&identity_map(APP_JS, "turbopack:///[project]/src/app.ts")).unwrap(),
        }],
    })
    .to_string();
    let evals = eval_chunk_fixture();
    // A webpack HMR update: the same eval modules in another wrapper.
    let hot = format!(
        "self[\"webpackHotUpdateshop\"](\"main\", {{\"./src/app.ts\": ((m) => {{\neval({});\n}})}});\n",
        serde_json::to_string("function pay(n) {\n  if (!n) {\n    return 0;\n  }\n  return n * 3;\n}\n\n//# sourceURL=webpack://shop/./src/app.ts?").unwrap()
    );
    let lib_evals = format!(
        "eval({});\n",
        serde_json::to_string(
            "function lib() { return 1; }\n//# sourceURL=webpack://shop/./node_modules/lib/index.js"
        )
        .unwrap()
    );
    let gz = {
        use std::io::Write as _;
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(inline.as_bytes()).unwrap();
        e.finish().unwrap()
    };
    let upstream = Router::new().fallback(any(move |req: axum::extract::Request| {
        let (inline, external, map, gz) = (inline.clone(), external.clone(), map.clone(), gz.clone());
        let (indexed, index_map, evals, lib_evals, hot) = (
            indexed.clone(),
            index_map.clone(),
            evals.clone(),
            lib_evals.clone(),
            hot.clone(),
        );
        async move {
            let js = [(header::CONTENT_TYPE, "text/javascript")];
            match req.uri().path() {
                "/" => (
                    [
                        (header::CONTENT_TYPE, "text/html"),
                        (header::CONTENT_SECURITY_POLICY, "script-src 'self'"),
                        (header::ETAG, "\"v1\""),
                    ],
                    "<!doctype html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'self'\"></head><body><script type=\"module\" src=\"/src/app.ts\"></script></body></html>",
                )
                    .into_response(),
                "/src/app.ts" => (js, inline).into_response(),
                "/src/ext.js" => (js, external).into_response(),
                "/src/ext.js.map" => ([(header::CONTENT_TYPE, "application/json")], map).into_response(),
                "/src/gz.js" => ([(header::CONTENT_TYPE, "text/javascript"), (header::CONTENT_ENCODING, "gzip")], gz).into_response(),
                "/src/idx.js" => (js, indexed).into_response(),
                "/src/idx.js.map" => ([(header::CONTENT_TYPE, "application/json")], index_map).into_response(),
                "/main.js" => (js, evals).into_response(),
                "/vendor.js" => (js, lib_evals).into_response(),
                "/main.1a2b.hot-update.js" => (js, hot).into_response(),
                "/node_modules/.vite/deps/lib.js" => (js, "export function lib() { return 1; }\n").into_response(),
                "/src/other.js" => (js, "export function other() { return 1; }\n").into_response(),
                "/hmr" => {
                    // A raw upgrade that echoes bytes, standing in for Vite's HMR socket.
                    let mut req = req;
                    let on = hyper::upgrade::on(&mut req);
                    tokio::spawn(async move {
                        if let Ok(io) = on.await {
                            let mut io = hyper_util::rt::TokioIo::new(io);
                            let mut buf = [0u8; 64];
                            use tokio::io::{AsyncReadExt, AsyncWriteExt};
                            while let Ok(n) = io.read(&mut buf).await {
                                if n == 0 || io.write_all(&buf[..n]).await.is_err() {
                                    break;
                                }
                            }
                        }
                    });
                    (
                        StatusCode::SWITCHING_PROTOCOLS,
                        [(header::CONNECTION, "upgrade"), (header::UPGRADE, "echo")],
                    )
                        .into_response()
                }
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, upstream).await.unwrap();
    });
    // Random, like a real run's.
    let nonce = new_trace_id();
    let mut cfg = GatewayConfig::new(nonce.clone());
    cfg.proxy = Some(ProxyConfig {
        upstream: format!("http://{addr}"),
        source: "web".into(),
        source_dir: dir.path().join("web"),
        root: src,
        sourcemaps: true,
        keep_devtools_maps: keep_maps,
        originals: originals.clone(),
        path_map: Vec::new(),
        linked_backend: None,
    });
    let gw = Gateway::start(cfg).await.unwrap();
    ProxyFixture {
        gw,
        nonce,
        originals,
        _dir: dir,
    }
}

async fn get_full(gw: &Gateway, path: &str) -> (u16, HeaderMap, String) {
    let client = proxy::client();
    let req = hyper::Request::get(format!("{}{path}", gw.url()))
        .header("accept-encoding", "gzip, br")
        .body(Full::new(Bytes::new()))
        .unwrap();
    let resp = client.request(req).await.unwrap();
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

fn counters(js: &str) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut rest = js;
    while let Some(i) = rest.find("__rd(") {
        rest = &rest[i + 5..];
        let end = rest.find(')').unwrap();
        if let Some((a, b)) = rest[..end].split_once(',') {
            if let (Ok(a), Ok(b)) = (a.parse(), b.parse()) {
                out.push((a, b));
            }
        }
    }
    out
}

#[tokio::test]
async fn proxy_html_gets_the_prelude_and_room_in_the_csp() {
    let f = proxy_fixture(false).await;
    let (status, headers, html) = get_full(&f.gw, "/").await;
    assert_eq!(status, 200);
    assert!(
        html.contains("<head><script>/* RelicDig prelude (MIT) */"),
        "{html}"
    );
    let hash = csp::script_hash(&instrument::prelude(&f.nonce));
    let policy = headers
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(policy, format!("script-src 'self' {hash}"));
    assert!(
        html.contains(&format!(
            "content=\"default-src 'self'; script-src 'self' {hash}\""
        )),
        "{html}"
    );
    assert!(headers.get("etag").is_none());
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
}

#[tokio::test]
async fn proxy_js_counts_for_the_original_typescript_blocks() {
    let f = proxy_fixture(false).await;
    let (status, _, js) = get_full(&f.gw, "/src/app.ts").await;
    assert_eq!(status, 200);
    assert!(
        !js.contains("sourceMappingURL"),
        "the stale map comment is dropped: {js}"
    );
    let calls = counters(&js);
    assert_eq!(calls.len(), 2, "pay() and its if branch: {js}");
    f.gw.open_window("t_1");
    let body = serde_json::to_vec(&calls).unwrap();
    let url = format!("/__relicdig/{}/hits", f.nonce);
    request(&f.gw, "POST", &url, Bytes::from(body)).await;
    let w = f.gw.close_window();
    let orig = f.originals.by_suffix("src/app.ts").unwrap();
    let want: BTreeSet<String> = orig.file.blocks.iter().map(|b| b.id.clone()).collect();
    assert_eq!(w.hits, want, "generated blocks alias the original blocks");
    assert!(f.gw.warnings().is_empty(), "{:?}", f.gw.warnings());
}

#[tokio::test]
async fn proxy_reads_external_maps_and_gzip_bodies() {
    let f = proxy_fixture(false).await;
    let (_, _, ext) = get_full(&f.gw, "/src/ext.js").await;
    assert_eq!(counters(&ext).len(), 2, "{ext}");
    let (status, headers, gz) = get_full(&f.gw, "/src/gz.js").await;
    assert_eq!(status, 200);
    assert!(headers.get("content-encoding").is_none());
    assert_eq!(counters(&gz).len(), 2, "{gz}");
}

#[tokio::test]
async fn proxy_leaves_library_and_foreign_code_alone() {
    let f = proxy_fixture(false).await;
    let (_, _, lib) = get_full(&f.gw, "/node_modules/.vite/deps/lib.js").await;
    assert_eq!(lib, "export function lib() { return 1; }\n");
    // No map and no matching original file: not ours.
    let (_, _, other) = get_full(&f.gw, "/src/other.js").await;
    assert_eq!(other, "export function other() { return 1; }\n");
}

#[tokio::test]
async fn proxy_can_keep_a_rewritten_map_for_devtools() {
    let f = proxy_fixture(true).await;
    let (_, _, js) = get_full(&f.gw, "/src/app.ts").await;
    let c = rd_srcmap::find_comment(&js).expect("a fresh map comment");
    let map = rd_srcmap::SourceMap::parse(&rd_srcmap::data_url(&c.url).unwrap()).unwrap();
    // `return n * 2;` is on line 4 of both the source and the output's code.
    let starts = rd_srcmap::line_starts(&js);
    let at = js.find("return n * 2;").unwrap();
    let (line, col) = rd_srcmap::position(&js, &starts, at);
    assert_eq!(map.lookup(line, col), Some((0, 4, 2)));
}

#[tokio::test]
async fn proxy_passes_upgrades_through() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let f = proxy_fixture(false).await;
    let mut s = tokio::net::TcpStream::connect(f.gw.addr()).await.unwrap();
    s.write_all(b"GET /hmr HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: echo\r\n\r\n")
        .await
        .unwrap();
    let mut buf = vec![0u8; 1024];
    let mut head = String::new();
    while !head.contains("\r\n\r\n") {
        let n = s.read(&mut buf).await.unwrap();
        assert!(n > 0, "connection closed: {head}");
        head.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    s.write_all(b"ping").await.unwrap();
    let mut got = [0u8; 4];
    tokio::time::timeout(std::time::Duration::from_secs(5), s.read_exact(&mut got))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&got, b"ping");
}

// ---- fixture mode -----------------------------------------------------------

#[tokio::test]
async fn fixture_calls_wait_for_the_run() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let nonce = new_trace_id();
    let mut cfg = GatewayConfig::new(nonce.clone());
    cfg.fixture = Some(tx);
    let gw = Gateway::start(cfg).await.unwrap();
    let run = tokio::spawn(async move {
        let mut seen = Vec::new();
        for _ in 0..2 {
            let req: FixtureRequest = rx.recv().await.unwrap();
            // The fixture must still be waiting while the run works.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            seen.push(req.call.clone());
            req.reply.send(Ok(())).unwrap();
        }
        seen
    });
    let started = std::time::Instant::now();
    let (status, _) = request(
        &gw,
        "POST",
        &format!("/__relicdig/{nonce}/test-begin"),
        Bytes::from(
            r#"{"project":"chromium","file":"a.spec.js","title":"a › b","line":3}"#.as_bytes(),
        ),
    )
    .await;
    assert_eq!(status, 204);
    assert!(started.elapsed() >= std::time::Duration::from_millis(50));
    let (status, _) = request(
        &gw,
        "POST",
        &format!("/__relicdig/{nonce}/test-end"),
        Bytes::from_static(br#"{"status":"failed","error":"boom"}"#),
    )
    .await;
    assert_eq!(status, 204);
    let seen = run.await.unwrap();
    assert_eq!(
        seen[0],
        FixtureCall::Begin(TestBegin {
            project: "chromium".into(),
            file: "a.spec.js".into(),
            title: "a › b".into(),
            line: 3,
            repeat: 0,
        })
    );
    assert_eq!(
        seen[1],
        FixtureCall::End(TestEnd {
            status: "failed".into(),
            error: Some("boom".into()),
        })
    );
    let (status, _) = request(
        &gw,
        "POST",
        "/__relicdig/wrong/test-end",
        Bytes::from_static(b"{\"status\":\"passed\"}"),
    )
    .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn fixture_calls_outside_fixture_mode_are_refused() {
    let nonce = new_trace_id();
    let gw = Gateway::start(GatewayConfig::new(nonce.clone()))
        .await
        .unwrap();
    let url = format!("/__relicdig/{nonce}/test-begin");
    let (status, body) = request(
        &gw,
        "POST",
        &url,
        Bytes::from_static(br#"{"project":"p","file":"f","title":"t"}"#),
    )
    .await;
    assert_eq!(status, 409, "{body}");
}

// ---- bundler output: index maps, eval modules ---------------------------------

/// The app module as webpack's `eval` devtools serve it: one chunk with a
/// plain `eval` module (named by its sourceURL), an `eval-source-map` module
/// with Trusted Types (as Next.js serves it) and a library module.
fn eval_chunk_fixture() -> String {
    let plain = "function pay(n) {\n  if (!n) {\n    return 0;\n  }\n  return n * 2;\n}\n\n//# sourceURL=webpack://shop/./src/app.ts?";
    let mapped = format!(
        "{APP_JS}//# sourceURL=[module]\n//# sourceMappingURL=data:application/json;charset=utf-8;base64,{}\n//# sourceURL=webpack-internal:///(app-pages-browser)/./src/app.ts",
        rd_srcmap::base64_encode(identity_map(APP_JS, "webpack://shop/./src/app.ts").as_bytes())
    );
    let lib =
        "function lib() { return 1; }\n//# sourceURL=webpack://shop/./node_modules/lib/index.js?";
    let lit = |s: &str| serde_json::to_string(s).unwrap();
    format!(
        "\"use strict\";\n(self.chunks = self.chunks || []).push([[\"main\"], {{\n\"./src/app.ts\": ((m, e, __webpack_require__) => {{\neval({});\n}}),\n\"(app-pages-browser)/./src/app.ts\": ((m, e, __webpack_require__) => {{\neval(__webpack_require__.ts({}));\n}}),\n\"./node_modules/lib/index.js\": ((m) => {{\neval({});\n}})\n}}]);\n",
        lit(plain),
        lit(&mapped),
        lit(lib)
    )
}

/// Every counter in `js`, sent as hits in one window: the block IDs they count for.
async fn hit_all(gw: &Gateway, nonce: &str, js: &str) -> BTreeSet<String> {
    gw.open_window("t_hits");
    let body = serde_json::to_vec(&counters(js)).unwrap();
    request(
        gw,
        "POST",
        &format!("/__relicdig/{nonce}/hits"),
        Bytes::from(body),
    )
    .await;
    gw.close_window().hits
}

/// The modules inside a served chunk's `eval` strings.
fn eval_modules(js: &str) -> Vec<String> {
    rd_scan::eval_string_literals(js)
        .into_iter()
        .map(|r| serde_json::from_str::<String>(&js[r]).unwrap())
        .collect()
}

#[tokio::test]
async fn proxy_reads_index_maps_with_project_sources() {
    let f = proxy_fixture(false).await;
    let (_, _, js) = get_full(&f.gw, "/src/idx.js").await;
    let hits = hit_all(&f.gw, &f.nonce, &js).await;
    let orig = f.originals.by_suffix("src/app.ts").unwrap();
    let want: BTreeSet<String> = orig.file.blocks.iter().map(|b| b.id.clone()).collect();
    assert_eq!(hits, want, "{js}");
}

#[tokio::test]
async fn proxy_instruments_eval_modules_and_puts_them_back() {
    let f = proxy_fixture(false).await;
    let (status, _, js) = get_full(&f.gw, "/main.js").await;
    assert_eq!(status, 200);
    // The prelude once, at the top of the chunk, after the directive.
    assert_eq!(js.matches("RelicDig prelude").count(), 1);
    assert!(
        js.starts_with("\"use strict\";;/* RelicDig prelude"),
        "{js}"
    );
    let modules = eval_modules(&js);
    assert_eq!(modules.len(), 3);
    // Plain `eval`: matched by name to the file its sourceURL names.
    assert!(
        modules[0].contains("function pay(n) {__rd(") && modules[0].contains("if (!n) {__rd("),
        "{}",
        modules[0]
    );
    // `eval-source-map`: through its inline map, whose comment is blanked.
    assert!(modules[1].contains("pay(n) {__rd("), "{}", modules[1]);
    assert!(!modules[1].contains("sourceMappingURL="), "{}", modules[1]);
    assert!(modules[1].ends_with("sourceURL=webpack-internal:///(app-pages-browser)/./src/app.ts"));
    // Library code is left as it was.
    assert!(!modules[2].contains("__rd("));
    let hits = hit_all(&f.gw, &f.nonce, &js).await;
    let orig = f.originals.by_suffix("src/app.ts").unwrap();
    let want: BTreeSet<String> = orig.file.blocks.iter().map(|b| b.id.clone()).collect();
    assert_eq!(hits, want);
    // The plain module had no map: matched by name, with a warning.
    let w = f.gw.warnings();
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0].code, "no_sourcemap");
    assert!(
        w[0].message
            .starts_with("src/app.ts: served in an eval module of /main.js,"),
        "{}",
        w[0].message
    );
    // A chunk of library modules only is not parsed or changed.
    let (_, _, vendor) = get_full(&f.gw, "/vendor.js").await;
    assert!(!vendor.contains("__rd(") && !vendor.contains("prelude"));
    let s = f.gw.frontend_stats();
    assert_eq!((s.scripts, s.instrumented, s.library), (2, 1, 1), "{s:?}");
}

#[tokio::test]
async fn webpack_hot_updates_get_counters_too() {
    let f = proxy_fixture(false).await;
    let (_, _, js) = get_full(&f.gw, "/main.1a2b.hot-update.js").await;
    let modules = eval_modules(&js);
    assert!(modules[0].contains("pay(n) {__rd("), "{js}");
    let hits = hit_all(&f.gw, &f.nonce, &js).await;
    assert_eq!(hits.len(), 2, "pay() and its if branch, by name");
}

#[tokio::test]
async fn eval_modules_can_keep_a_rewritten_map() {
    let f = proxy_fixture(true).await;
    let (_, _, js) = get_full(&f.gw, "/main.js").await;
    let module = &eval_modules(&js)[1];
    let c = rd_srcmap::find_comment(module).expect("a fresh map comment in the module");
    let map = rd_srcmap::SourceMap::parse(&rd_srcmap::data_url(&c.url).unwrap()).unwrap();
    let starts = rd_srcmap::line_starts(module);
    let at = module.find("return n * 2;").unwrap();
    let (line, col) = rd_srcmap::position(module, &starts, at);
    assert_eq!(map.lookup(line, col), Some((0, 4, 2)));
}

#[tokio::test]
async fn proxy_counts_scripts_by_reason() {
    let f = proxy_fixture(false).await;
    get_full(&f.gw, "/").await;
    get_full(&f.gw, "/src/app.ts").await;
    get_full(&f.gw, "/src/app.ts").await; // cached: counted once
    get_full(&f.gw, "/src/other.js").await;
    get_full(&f.gw, "/node_modules/.vite/deps/lib.js").await;
    let s = f.gw.frontend_stats();
    assert_eq!(s.pages, 1);
    assert_eq!(s.scripts, 3);
    assert_eq!(s.instrumented, 1);
    assert_eq!(s.no_map, 1);
    assert_eq!(s.library, 1);
    assert_eq!(s.reasons(), "1 with no source map, 1 library code");
}

/// An upstream that drops the first connection after reading the request,
/// then answers `200 ok`: a keep-alive socket the server closed.
async fn flaky_upstream() -> (std::net::SocketAddr, Arc<std::sync::atomic::AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let conns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = conns.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let n = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let mut head = Vec::new();
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(k) => head.extend_from_slice(&buf[..k]),
                    }
                }
                if n == 0 {
                    return; // dropped without a response
                }
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 2\r\n\r\nok")
                    .await;
            });
        }
    });
    (addr, conns)
}

async fn gateway_in_front_of(addr: std::net::SocketAddr) -> (Gateway, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = GatewayConfig::new(new_trace_id());
    cfg.proxy = Some(ProxyConfig {
        upstream: format!("http://{addr}"),
        source: "web".into(),
        source_dir: dir.path().to_path_buf(),
        root: dir.path().to_path_buf(),
        sourcemaps: true,
        ..Default::default()
    });
    (Gateway::start(cfg).await.unwrap(), dir)
}

#[tokio::test]
async fn proxy_retries_a_get_once_on_a_dropped_connection() {
    let (addr, conns) = flaky_upstream().await;
    let (gw, _dir) = gateway_in_front_of(addr).await;
    let (status, body) = get(&gw, "/page").await;
    assert_eq!((status, body.as_str()), (200, "ok"));
    assert_eq!(conns.load(std::sync::atomic::Ordering::SeqCst), 2);
    let s = gw.frontend_stats();
    assert_eq!((s.retries, s.dev_server_errors), (1, 0));
}

#[tokio::test]
async fn proxy_does_not_retry_a_post_and_counts_the_502() {
    let (addr, conns) = flaky_upstream().await;
    let (gw, _dir) = gateway_in_front_of(addr).await;
    gw.open_window("t_post");
    let (status, _) = request(&gw, "POST", "/form?token=secret", Bytes::from_static(b"{}")).await;
    assert_eq!(status, 502);
    gw.close_window();
    assert_eq!(conns.load(std::sync::atomic::Ordering::SeqCst), 1);
    let s = gw.frontend_stats();
    assert_eq!((s.retries, s.dev_server_errors), (0, 1));
    assert!(
        s.error_samples[0].starts_with("POST /form (test t_post): "),
        "{:?}",
        s.error_samples
    );
}

#[tokio::test]
async fn next_dev_origin_is_rewritten_on_next_paths_only() {
    type Seen = Vec<(String, Option<String>)>;
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let seen2 = seen.clone();
    let upstream = Router::new().fallback(any(move |req: axum::extract::Request| {
        let seen = seen2.clone();
        async move {
            let origin = req
                .headers()
                .get("origin")
                .map(|v| v.to_str().unwrap().to_string());
            seen.lock()
                .unwrap()
                .push((req.uri().path().to_string(), origin));
            "x"
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, upstream).await.unwrap();
    });
    let (gw, _dir) = gateway_in_front_of(addr).await;
    let client = proxy::client();
    // The gateway's own pages send its address as their Origin (and as the
    // Host, which the client sets from the URL).
    let own = gw.url();
    let other_port = format!("http://127.0.0.1:{}", gw.addr().port().wrapping_add(1));
    for (path, origin) in [
        ("/_next/static/chunks/app.js", own.as_str()),
        ("/__nextjs_original-stack-frames", own.as_str()),
        ("/shop/_next/data/x.json", own.as_str()),
        ("/checkout", own.as_str()),
        ("/_next/x", "null"),
        // Pages of other sites keep their Origin, so Next.js refuses them.
        ("/_next/static/chunks/app.js", "https://evil.example"),
        ("/__nextjs_launch-editor", "http://127.0.0.1:9"),
        ("/_next/static/chunks/app.js", other_port.as_str()),
    ] {
        let req = hyper::Request::post(format!("{}{path}", gw.url()))
            .header("origin", origin)
            .body(Full::new(Bytes::new()))
            .unwrap();
        client.request(req).await.unwrap();
    }
    let port = addr.port();
    let local = Some(format!("http://localhost:{port}"));
    let kept = |o: &str| Some(o.to_string());
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            ("/_next/static/chunks/app.js".to_string(), local.clone()),
            ("/__nextjs_original-stack-frames".to_string(), local.clone()),
            ("/shop/_next/data/x.json".to_string(), local),
            // Server actions post to page URLs and compare Origin with Host.
            ("/checkout".to_string(), kept(&own)),
            ("/_next/x".to_string(), kept("null")),
            (
                "/_next/static/chunks/app.js".to_string(),
                kept("https://evil.example")
            ),
            (
                "/__nextjs_launch-editor".to_string(),
                kept("http://127.0.0.1:9")
            ),
            ("/_next/static/chunks/app.js".to_string(), kept(&other_port)),
        ]
    );
}

#[tokio::test]
async fn linked_backend_requests_are_in_flight_and_recorded() {
    // `/slow` answers once the test has seen it in flight.
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = release.clone();
    let upstream = Router::new().fallback(any(move |req: axum::extract::Request| {
        let gate = gate.clone();
        async move {
            if req.uri().path() == "/slow" {
                gate.notified().await;
            }
            let tp = req.headers().get("traceparent").is_some();
            format!("traceparent={tp}")
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, upstream).await.unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = GatewayConfig::new(new_trace_id());
    cfg.proxy = Some(ProxyConfig {
        upstream: format!("http://{addr}"),
        source_dir: dir.path().to_path_buf(),
        root: dir.path().to_path_buf(),
        linked_backend: Some("next".into()),
        ..Default::default()
    });
    let gw = Arc::new(Gateway::start(cfg).await.unwrap());
    gw.open_window("t_linked");
    let slow = {
        let gw = gw.clone();
        tokio::spawn(async move { get(&gw, "/slow").await })
    };
    // On a busy machine a new loopback connection can take many seconds.
    let waited = std::time::Instant::now();
    while gw.activity().inflight == 0 && waited.elapsed() < std::time::Duration::from_secs(60) {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(gw.activity().inflight, 1, "a GET counts as in flight");
    release.notify_one();
    let (_, body) = slow.await.unwrap();
    assert_eq!(body, "traceparent=false", "a page GET is not recorded");
    let (status, body) = request(&gw, "POST", "/cart", Bytes::from_static(b"x")).await;
    assert_eq!((status, body.as_str()), (200, "traceparent=true"));
    assert_eq!(gw.activity().inflight, 0);
    let w = gw.close_window();
    assert_eq!(w.requests.len(), 1);
    let r = &w.requests[0];
    assert_eq!(
        (
            r.method.as_str(),
            r.path.as_str(),
            r.status,
            r.backend.as_str()
        ),
        ("POST", "/cart", 200, "next")
    );
}

#[tokio::test]
async fn next_internal_requests_are_in_flight_but_not_recorded() {
    // The dev overlay POSTs `/__nextjs_original-stack-frames` when it shows an
    // error; it answers once the test has seen it in flight.
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = release.clone();
    let upstream = Router::new().fallback(any(move |req: axum::extract::Request| {
        let gate = gate.clone();
        async move {
            if req.uri().path() == "/__nextjs_original-stack-frames" {
                gate.notified().await;
            }
            "x"
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, upstream).await.unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = GatewayConfig::new(new_trace_id());
    cfg.proxy = Some(ProxyConfig {
        upstream: format!("http://{addr}"),
        source_dir: dir.path().to_path_buf(),
        root: dir.path().to_path_buf(),
        linked_backend: Some("next".into()),
        ..Default::default()
    });
    let gw = Arc::new(Gateway::start(cfg).await.unwrap());
    gw.open_window("t_overlay");
    let frames = {
        let gw = gw.clone();
        tokio::spawn(async move {
            request(
                &gw,
                "POST",
                "/__nextjs_original-stack-frames",
                Bytes::from_static(b"{}"),
            )
            .await
        })
    };
    let waited = std::time::Instant::now();
    while gw.activity().inflight == 0 && waited.elapsed() < std::time::Duration::from_secs(60) {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(gw.activity().inflight, 1, "in flight for the settle window");
    release.notify_one();
    assert_eq!(frames.await.unwrap().0, 200);
    for path in ["/_next/static/chunks/x.js", "/shop/_next/data/a.json"] {
        let (status, _) = request(&gw, "POST", path, Bytes::new()).await;
        assert_eq!(status, 200);
    }
    // A server action posts to the page: that one is the test's.
    request(&gw, "POST", "/", Bytes::from_static(b"[]")).await;
    assert_eq!(gw.activity().inflight, 0);
    let w = gw.close_window();
    let seen: Vec<(&str, &str)> = w
        .requests
        .iter()
        .map(|r| (r.method.as_str(), r.path.as_str()))
        .collect();
    assert_eq!(seen, vec![("POST", "/")]);
}

// ---- Next.js HMR socket (Turbopack updates) and files edited after the scan ----

/// One unmasked frame.
fn ws_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![if fin { 0x80 } else { 0 } | opcode];
    match payload.len() {
        n if n < 126 => out.push(n as u8),
        n if n <= 0xffff => {
            out.push(126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(payload);
    out
}

/// One masked frame, as a browser sends it.
fn ws_masked(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let key = [7u8, 1, 2, 9];
    assert!(payload.len() < 126);
    let mut out = vec![0x80 | opcode, 0x80 | payload.len() as u8];
    out.extend_from_slice(&key);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
    out
}

/// Split a byte stream into frames: (fin, opcode, payload).
fn ws_frames(mut b: &[u8]) -> Vec<(bool, u8, Vec<u8>)> {
    let mut out = Vec::new();
    while b.len() >= 2 {
        let (fin, opcode) = (b[0] & 0x80 != 0, b[0] & 0x0f);
        assert_eq!(b[1] & 0x80, 0, "frames to the browser are not masked");
        let (len, at) = match b[1] & 0x7f {
            126 => (u16::from_be_bytes([b[2], b[3]]) as usize, 4),
            127 => (
                u64::from_be_bytes(b[2..10].try_into().unwrap()) as usize,
                10,
            ),
            n => (n as usize, 2),
        };
        out.push((fin, opcode, b[at..at + len].to_vec()));
        b = &b[at + len..];
    }
    assert!(b.is_empty(), "a partial frame at the end");
    out
}

/// A Turbopack update message with one module of `code`, `url` and a map
/// whose source is `source`.
fn turbopack_update(code: &str, url: &str, source: &str) -> String {
    serde_json::json!({
        "type": "turbopack-message",
        "data": [{
            "resource": { "path": "static/chunks/app.js", "headers": null },
            "type": "partial",
            "instruction": {
                "type": "ChunkListUpdate",
                "merged": [{
                    "type": "EcmascriptMergedUpdate",
                    "entries": { "[project]/src/app.ts [app-client] (ecmascript)": {
                        "code": code, "url": url, "map": identity_map(code, source)
                    }},
                    "chunks": { "static/chunks/app.js": { "type": "partial" } }
                }]
            }
        }],
        "hmrVersion": "1"
    })
    .to_string()
}

/// A gateway in front of a dev server whose `/_next/hmr` socket reads the
/// browser's first frame (`client_frame` bytes long), then sends `frames`
/// and closes. Returns the gateway, nonce, the upgrade request's headers
/// and the bytes the dev server got.
#[allow(clippy::type_complexity)]
async fn hmr_fixture(
    frames: Vec<u8>,
    client_frame: usize,
) -> (
    ProxyFixture,
    Arc<Mutex<Option<HeaderMap>>>,
    Arc<Mutex<Vec<u8>>>,
) {
    use axum::response::IntoResponse;
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("web/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("app.ts"), APP_TS).unwrap();
    let scanned =
        rd_scan::scan_source("web", "src/app.ts", rd_scan::Lang::TypeScript, APP_TS).unwrap();
    let originals = Arc::new(Originals::new(vec![(
        src.join("app.ts"),
        scanned,
        APP_TS.to_string(),
    )]));
    let headers: Arc<Mutex<Option<HeaderMap>>> = Arc::default();
    let got: Arc<Mutex<Vec<u8>>> = Arc::default();
    let (h2, g2) = (headers.clone(), got.clone());
    let upstream = Router::new().fallback(any(move |mut req: axum::extract::Request| {
        let (headers, got, frames) = (h2.clone(), g2.clone(), frames.clone());
        async move {
            if req.uri().path() != "/_next/hmr" {
                return StatusCode::NOT_FOUND.into_response();
            }
            *headers.lock().unwrap() = Some(req.headers().clone());
            let on = hyper::upgrade::on(&mut req);
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let Ok(io) = on.await else { return };
                let mut io = hyper_util::rt::TokioIo::new(io);
                let mut buf = vec![0u8; client_frame];
                if io.read_exact(&mut buf).await.is_ok() {
                    *got.lock().unwrap() = buf;
                }
                let _ = io.write_all(&frames).await;
                let _ = io.shutdown().await;
            });
            (
                StatusCode::SWITCHING_PROTOCOLS,
                [
                    (axum::http::header::CONNECTION, "upgrade"),
                    (axum::http::header::UPGRADE, "websocket"),
                ],
            )
                .into_response()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, upstream).await.unwrap();
    });
    let nonce = new_trace_id();
    let mut cfg = GatewayConfig::new(nonce.clone());
    cfg.proxy = Some(ProxyConfig {
        upstream: format!("http://{addr}"),
        source: "web".into(),
        source_dir: dir.path().join("web"),
        root: src,
        sourcemaps: true,
        originals: originals.clone(),
        ..Default::default()
    });
    let gw = Gateway::start(cfg).await.unwrap();
    (
        ProxyFixture {
            gw,
            nonce,
            originals,
            _dir: dir,
        },
        headers,
        got,
    )
}

#[tokio::test]
async fn turbopack_updates_on_the_hmr_socket_get_counters() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let update = turbopack_update(
        APP_JS,
        "static/chunks/app.js?id=%5Bproject%5D/src/app.ts",
        "turbopack:///[project]/src/app.ts",
    );
    let library = turbopack_update(
        "function lib() { return 1; }\n",
        "static/chunks/lib.js?id=%5Bproject%5D/node_modules/lib/index.js",
        "turbopack:///[project]/node_modules/lib/index.js",
    );
    // What the dev server sends: the update in three fragments, with a
    // control frame between two of them.
    let building = ws_frame(true, 1, br#"{"type":"building"}"#);
    let ping = ws_frame(true, 9, b"p1");
    let pong = ws_frame(true, 10, b"p2");
    let (a, rest) = update.as_bytes().split_at(40);
    let (b, c) = rest.split_at(100);
    let binary = ws_frame(true, 2, b"\x00\x01\"turbopack-message\"");
    let lib = ws_frame(true, 1, library.as_bytes());
    let close = ws_frame(true, 8, &[0x03, 0xe8]);
    let mut frames = Vec::new();
    for f in [
        building.clone(),
        ping.clone(),
        ws_frame(false, 1, a),
        pong.clone(),
        ws_frame(false, 0, b),
        ws_frame(true, 0, c),
        binary.clone(),
        lib.clone(),
        close.clone(),
    ] {
        frames.extend(f);
    }
    let browser = ws_masked(1, br#"{"event":"client-success"}"#);
    let (f, headers, got) = hmr_fixture(frames, browser.len()).await;

    let mut s = tokio::net::TcpStream::connect(f.gw.addr()).await.unwrap();
    s.write_all(
        b"GET /_next/hmr?id=x HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nOrigin: http://x\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n\r\n",
    )
    .await
    .unwrap();
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 4096];
    let head_end = loop {
        let n = s.read(&mut chunk).await.unwrap();
        assert!(n > 0, "closed before the 101");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    assert!(buf.starts_with(b"HTTP/1.1 101"));
    s.write_all(&browser).await.unwrap();
    let mut body = buf.split_off(head_end);
    tokio::time::timeout(std::time::Duration::from_secs(30), s.read_to_end(&mut body))
        .await
        .unwrap()
        .unwrap();

    // The browser's frame reached the dev server as it was sent; the upgrade
    // went up without compression and with a localhost Origin.
    assert_eq!(*got.lock().unwrap(), browser);
    let h = headers.lock().unwrap().clone().unwrap();
    assert!(h.get("sec-websocket-extensions").is_none());
    assert!(
        h.get("origin")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("http://localhost:")
    );

    let got = ws_frames(&body);
    let as_frame = |f: &(bool, u8, Vec<u8>)| ws_frame(f.0, f.1, &f.2);
    assert_eq!(got.len(), 7, "{got:?}");
    assert_eq!(as_frame(&got[0]), building);
    assert_eq!(as_frame(&got[1]), ping);
    // The control frame goes on at once; the update follows in one frame.
    assert_eq!(as_frame(&got[2]), pong);
    let (fin, opcode, payload) = &got[3];
    assert!(*fin && *opcode == 1);
    assert_eq!(as_frame(&got[4]), binary);
    assert_eq!(as_frame(&got[5]), lib, "library modules are left alone");
    assert_eq!(as_frame(&got[6]), close);

    let msg: serde_json::Value = serde_json::from_slice(payload).unwrap();
    let entry = &msg["data"][0]["instruction"]["merged"][0]["entries"]["[project]/src/app.ts [app-client] (ecmascript)"];
    let code = entry["code"].as_str().unwrap();
    assert!(code.starts_with("export function pay(n) {__rd("), "{code}");
    assert!(!code.contains("RelicDig prelude"));
    assert!(
        entry["map"].is_null(),
        "the old map no longer fits the code"
    );
    // Everything else is as it was.
    let mut want: serde_json::Value = serde_json::from_str(&update).unwrap();
    let mut have = msg.clone();
    for m in [&mut want, &mut have] {
        let e = &mut m["data"][0]["instruction"]["merged"][0]["entries"]["[project]/src/app.ts [app-client] (ecmascript)"];
        e["code"] = serde_json::Value::Null;
        e["map"] = serde_json::Value::Null;
    }
    assert_eq!(have, want);

    let hits = hit_all(&f.gw, &f.nonce, code).await;
    let orig = f.originals.by_suffix("src/app.ts").unwrap();
    let all: BTreeSet<String> = orig.file.blocks.iter().map(|b| b.id.clone()).collect();
    assert_eq!(hits, all);
    let st = f.gw.frontend_stats();
    assert_eq!(
        (st.hmr_updates, st.hmr_modules, st.hmr_errors),
        (2, 1, 0),
        "{st:?}"
    );
}

#[tokio::test]
async fn hmr_upgrades_from_other_sites_keep_their_origin() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (f, headers, _) = hmr_fixture(Vec::new(), 0).await;
    let host = f.gw.addr().to_string();
    let mut s = tokio::net::TcpStream::connect(f.gw.addr()).await.unwrap();
    s.write_all(
        format!("GET /_next/hmr?id=x HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nOrigin: https://evil.example\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n")
            .as_bytes(),
    )
    .await
    .unwrap();
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 4096];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = tokio::time::timeout(std::time::Duration::from_secs(30), s.read(&mut chunk))
            .await
            .unwrap()
            .unwrap();
        assert!(n > 0, "closed before the response head");
        buf.extend_from_slice(&chunk[..n]);
    }
    // The dev server gets the other site's Origin, so Next.js refuses the
    // socket.
    let h = headers.lock().unwrap().clone().unwrap();
    assert_eq!(h.get("origin").unwrap(), "https://evil.example");
}

#[tokio::test]
async fn hmr_updates_that_cannot_be_read_go_on_unchanged() {
    let (f, _, _) = hmr_fixture(Vec::new(), 0).await;
    let cfg = f.gw.inner.cfg.proxy.as_ref().unwrap();
    let run = |p: &[u8]| crate::hmr::rewrite_update(&f.gw.inner, cfg, "/_next/", p);
    assert_eq!(run(br#"{"type":"turbopack-message","data":[}"#), None);
    assert_eq!(run(br#"{"type":"building"}"#), None);
    // An update with no `instruction` or `entries` is not given any.
    assert_eq!(
        run(br#"{"type":"turbopack-message","data":[{"type":"restart"}]}"#),
        None
    );
    let st = f.gw.frontend_stats();
    assert_eq!((st.hmr_updates, st.hmr_errors), (1, 1));
}

#[tokio::test]
async fn hmr_updates_can_keep_a_rewritten_map() {
    let (f, _, _) = hmr_fixture(Vec::new(), 0).await;
    let mut cfg = f.gw.inner.cfg.proxy.clone().unwrap();
    cfg.keep_devtools_maps = true;
    let update = turbopack_update(
        APP_JS,
        "static/chunks/app.js",
        "turbopack:///[project]/src/app.ts",
    );
    let out = crate::hmr::rewrite_update(&f.gw.inner, &cfg, "/_next/", update.as_bytes()).unwrap();
    let msg: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let entry = &msg["data"][0]["instruction"]["merged"][0]["entries"]["[project]/src/app.ts [app-client] (ecmascript)"];
    let code = entry["code"].as_str().unwrap();
    assert!(
        !code.contains("sourceMappingURL"),
        "the page adds the comment"
    );
    let map = rd_srcmap::SourceMap::parse(entry["map"].as_str().unwrap().as_bytes()).unwrap();
    let starts = rd_srcmap::line_starts(code);
    let at = code.find("return n * 2;").unwrap();
    let (line, col) = rd_srcmap::position(code, &starts, at);
    assert_eq!(map.lookup(line, col), Some((0, 4, 2)));
}

#[tokio::test]
async fn real_turbopack_hmr_update_of_an_edited_file_counts_by_name() {
    // A real `next dev` update after an edit to Cart.tsx (two string
    // literals changed and a comment added); the map's sourcesContent is the
    // edited file.
    let message = testdata("turbopack-hmr-update.json");
    let parsed: serde_json::Value = serde_json::from_str(&message).unwrap();
    let id = "[project]/app/Cart.tsx [app-client] (ecmascript)";
    let entry = &parsed["data"][0]["instruction"]["merged"][0]["entries"][id];
    let map: serde_json::Value = serde_json::from_str(entry["map"].as_str().unwrap()).unwrap();
    let edited = map["sections"][0]["map"]["sourcesContent"][0]
        .as_str()
        .unwrap()
        .to_string();
    let scanned = edited
        .replace(
            "setMessage('Item added (hot)'); // edit 0",
            "setMessage('Item added');",
        )
        .replace("Add item (hot)", "Add item");
    assert_ne!(scanned, edited);
    // The edited copy is on disk; the run scanned the one before the edit.
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("Cart.tsx"), &edited).unwrap();
    let url = format!(
        "file:///{}/app/Cart.tsx",
        dir.path()
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
    );
    let message = message.replace("file:///C:/project/app/Cart.tsx", &url);
    let files = [(app.join("Cart.tsx"), "app/Cart.tsx", scanned.as_str())];
    let (gw, nonce, o) = real_fixture(Vec::new(), dir.path(), &app, &files).await;
    let cfg = gw.inner.cfg.proxy.as_ref().unwrap();
    let out = crate::hmr::rewrite_update(&gw.inner, cfg, "/_next/", message.as_bytes())
        .expect("the update gets counters");
    let msg: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let code = msg["data"][0]["instruction"]["merged"][0]["entries"][id]["code"]
        .as_str()
        .unwrap();
    let hits = hit_all(&gw, &nonce, code).await;
    let (hit, missed) = split_hits(&o, "app/Cart.tsx", &hits);
    assert!(missed.is_empty(), "{missed:?}");
    assert!(hit.contains(&"Cart/addItem".to_string()), "{hit:?}");
    let w = gw.warnings();
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(
        (w[0].code.as_str(), w[0].file.as_str()),
        ("source_edited", "app/Cart.tsx")
    );

    // A copy on disk that differs from the update too: not counted.
    std::fs::write(app.join("Cart.tsx"), format!("{edited}\n// later\n")).unwrap();
    let (gw, _, _) = real_fixture(Vec::new(), dir.path(), &app, &files).await;
    let cfg = gw.inner.cfg.proxy.as_ref().unwrap();
    assert!(crate::hmr::rewrite_update(&gw.inner, cfg, "/_next/", message.as_bytes()).is_none());
    let codes: Vec<String> = gw.warnings().into_iter().map(|w| w.code).collect();
    assert_eq!(codes, vec!["source_mismatch"]);
}

#[tokio::test]
async fn served_code_of_a_file_edited_after_the_scan_counts_by_name() {
    // A new function above `pay`: `pay` and its branch keep their IDs, `tax`
    // is not a block of the run.
    const EDITED_TS: &str = "export function tax(n: number): number {\n  return n;\n}\nexport function pay(n: number): number {\n  if (!n) {\n    return 0;\n  }\n  return n * 2;\n}\n";
    const EDITED_JS: &str = "export function tax(n) {\n  return n;\n}\nexport function pay(n) {\n  if (!n) {\n    return 0;\n  }\n  return n * 2;\n}\n";
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("app.ts"), EDITED_TS).unwrap();
    let inline = |content: &str| {
        format!(
            "{EDITED_JS}//# sourceMappingURL=data:application/json;base64,{}\n",
            rd_srcmap::base64_encode(identity_map_of(EDITED_JS, "app.ts", content).as_bytes())
        )
    };
    let routes = vec![
        ("/src/app.ts", inline(EDITED_TS)),
        ("/src/stale.ts", inline("export const other = 1;\n")),
    ];
    let files = [(src.join("app.ts"), "src/app.ts", APP_TS)];
    let (gw, nonce, o) = real_fixture(routes, dir.path(), &src, &files).await;
    let (_, _, js) = get_full(&gw, "/src/app.ts").await;
    assert_eq!(counters(&js).len(), 2, "pay() and its branch only: {js}");
    let hits = hit_all(&gw, &nonce, &js).await;
    let (_, missed) = split_hits(&o, "src/app.ts", &hits);
    assert!(missed.is_empty(), "{missed:?}");
    let (_, _, stale) = get_full(&gw, "/src/stale.ts").await;
    assert!(!stale.contains("__rd("));
    let codes: Vec<String> = gw.warnings().into_iter().map(|w| w.code).collect();
    assert_eq!(codes, vec!["source_edited", "source_mismatch"]);
}

// ---- script cache ----------------------------------------------------------

#[tokio::test]
async fn concurrent_requests_for_a_script_instrument_it_once() {
    let project = std::path::PathBuf::from("C:/project");
    let files = [
        (project.join("app/Cart.tsx"), "app/Cart.tsx", NEXT_CART),
        (project.join("app/Help.tsx"), "app/Help.tsx", NEXT_HELP),
    ];
    let routes = vec![(
        "/_next/static/chunks/app/page.js",
        testdata("next-webpack-page.js"),
    )];
    let (gw, _, _) = real_fixture(routes, &project, &project.join("app"), &files).await;
    let gw = Arc::new(gw);
    let jobs: Vec<_> = (0..8)
        .map(|_| {
            let gw = gw.clone();
            tokio::spawn(async move { get_full(&gw, "/_next/static/chunks/app/page.js").await.2 })
        })
        .collect();
    let mut bodies = BTreeSet::new();
    for j in jobs {
        bodies.insert(j.await.unwrap());
    }
    assert_eq!(bodies.len(), 1, "every request got the same counters");
    let s = gw.frontend_stats();
    assert_eq!((s.scripts, s.instrumented), (1, 1), "{s:?}");
    assert!(gw.inner.pending_scripts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn only_the_newest_copy_of_a_script_is_kept() {
    // A dev server that serves a new version of `/src/app.ts` on every request.
    let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let n2 = n.clone();
    let upstream = Router::new().fallback(any(move || {
        let v = n2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        async move {
            (
                [(axum::http::header::CONTENT_TYPE, "text/javascript")],
                format!(
                    "{APP_JS}// v{}\n//# sourceMappingURL=data:application/json;base64,{}\n",
                    v % 2,
                    rd_srcmap::base64_encode(identity_map(APP_JS, "app.ts").as_bytes())
                ),
            )
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, upstream).await.unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("web/src");
    std::fs::create_dir_all(&src).unwrap();
    let scanned =
        rd_scan::scan_source("web", "src/app.ts", rd_scan::Lang::TypeScript, APP_TS).unwrap();
    let originals = Arc::new(Originals::new(vec![(
        src.join("app.ts"),
        scanned,
        APP_TS.to_string(),
    )]));
    let mut cfg = GatewayConfig::new(new_trace_id());
    cfg.proxy = Some(ProxyConfig {
        upstream: format!("http://{addr}"),
        source: "web".into(),
        source_dir: dir.path().join("web"),
        root: src,
        sourcemaps: true,
        originals,
        ..Default::default()
    });
    let gw = Gateway::start(cfg).await.unwrap();
    let mut first = None;
    for _ in 0..3 {
        let (_, _, js) = get_full(&gw, "/src/app.ts").await;
        first.get_or_insert(counters(&js)[0].0);
    }
    let reg = gw.inner.registry.read().unwrap();
    assert_eq!(reg.scripts.by_path.len(), 1, "one copy per URL path");
    // v0, v1, then v0 again: instrumented anew in a new slot, and the first
    // slot still counts for a page that loaded it.
    assert_eq!(gw.frontend_stats().scripts, 3);
    let slot = &reg.files[first.unwrap() as usize];
    assert_eq!(slot.iter().flatten().count(), 2);
}

// ---- real bundler output (testdata from Next.js 16.5.1 and webpack 5.113 probes) ----

const NEXT_CART: &str = include_str!("../../rd-scan/testdata/generated/next-Cart.tsx");
const NEXT_HELP: &str = include_str!("../../rd-scan/testdata/generated/next-Help.tsx");
const REACT_APP: &str = include_str!("../../rd-scan/testdata/generated/react-App.tsx");
const REACT_HELP: &str = include_str!("../../rd-scan/testdata/generated/react-Help.tsx");

/// A gateway in front of an upstream that serves `routes` (path, body), with
/// `files` (absolute path, path from `source_dir`, text) as the scanned frontend.
async fn real_fixture(
    routes: Vec<(&'static str, String)>,
    source_dir: &std::path::Path,
    root: &std::path::Path,
    files: &[(std::path::PathBuf, &str, &str)],
) -> (Gateway, String, Arc<Originals>) {
    let originals = Arc::new(Originals::new(
        files
            .iter()
            .map(|(abs, rel, text)| {
                let text = text.replace("\r\n", "\n");
                let f = rd_scan::scan_source("web", rel, rd_scan::Lang::Tsx, &text).unwrap();
                (abs.clone(), f, text)
            })
            .collect(),
    ));
    let routes = Arc::new(routes);
    let upstream = Router::new().fallback(any(move |req: axum::extract::Request| {
        let routes = routes.clone();
        async move {
            use axum::response::IntoResponse;
            let path = req.uri().path().to_string();
            match routes.iter().find(|(p, _)| *p == path) {
                Some((p, body)) => {
                    let ctype = if p.ends_with(".map") {
                        "application/json"
                    } else {
                        "application/javascript"
                    };
                    ([(axum::http::header::CONTENT_TYPE, ctype)], body.clone()).into_response()
                }
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, upstream).await.unwrap();
    });
    let nonce = new_trace_id();
    let mut cfg = GatewayConfig::new(nonce.clone());
    cfg.proxy = Some(ProxyConfig {
        upstream: format!("http://{addr}"),
        source: "web".into(),
        source_dir: source_dir.to_path_buf(),
        root: root.to_path_buf(),
        sourcemaps: true,
        originals: originals.clone(),
        ..Default::default()
    });
    (Gateway::start(cfg).await.unwrap(), nonce, originals)
}

/// Names of `file`'s blocks among `hits`, and of those not.
fn split_hits(o: &Originals, path: &str, hits: &BTreeSet<String>) -> (Vec<String>, Vec<String>) {
    let f = o.by_suffix(path).unwrap();
    let (hit, missed): (Vec<_>, Vec<_>) = f.file.blocks.iter().partition(|b| hits.contains(&b.id));
    (
        hit.iter().map(|b| b.qualified_name.clone()).collect(),
        missed.iter().map(|b| b.qualified_name.clone()).collect(),
    )
}

fn testdata(name: &str) -> String {
    std::fs::read_to_string(format!("{}/testdata/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[tokio::test]
async fn real_next_webpack_dev_chunk_maps_through_its_eval_modules() {
    // `next dev --webpack`: eval-source-map modules with absolute Windows sources.
    let project = std::path::PathBuf::from("C:/project");
    let files = [
        (project.join("app/Cart.tsx"), "app/Cart.tsx", NEXT_CART),
        (project.join("app/Help.tsx"), "app/Help.tsx", NEXT_HELP),
    ];
    let routes = vec![(
        "/_next/static/chunks/app/page.js",
        testdata("next-webpack-page.js"),
    )];
    let (gw, nonce, o) = real_fixture(routes, &project, &project.join("app"), &files).await;
    let (_, _, js) = get_full(&gw, "/_next/static/chunks/app/page.js").await;
    for m in eval_modules(&js) {
        assert!(!m.contains("RelicDig prelude"));
    }
    let hits = hit_all(&gw, &nonce, &js).await;
    let (_, cart_missed) = split_hits(&o, "app/Cart.tsx", &hits);
    let (_, help_missed) = split_hits(&o, "app/Help.tsx", &hits);
    assert!(cart_missed.is_empty(), "{cart_missed:?}");
    assert!(help_missed.is_empty(), "{help_missed:?}");
    assert!(gw.warnings().is_empty(), "{:?}", gw.warnings());
}

#[tokio::test]
async fn real_webpack_eval_chunks_match_by_name() {
    // webpack's default `eval` devtool: no maps, modules named by sourceURL.
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let files = [
        (src.join("App.tsx"), "src/App.tsx", REACT_APP),
        (src.join("Help.tsx"), "src/Help.tsx", REACT_HELP),
    ];
    let routes = vec![
        ("/main.js", testdata("webpack-eval-main.js")),
        ("/src_Help_tsx.js", testdata("webpack-eval-help.js")),
    ];
    let (gw, nonce, o) = real_fixture(routes, dir.path(), &src, &files).await;
    let (_, _, main) = get_full(&gw, "/main.js").await;
    let (_, _, help) = get_full(&gw, "/src_Help_tsx.js").await;
    let mut hits = hit_all(&gw, &nonce, &main).await;
    hits.extend(hit_all(&gw, &nonce, &help).await);
    let (app_hit, app_missed) = split_hits(&o, "src/App.tsx", &hits);
    let (help_hit, help_missed) = split_hits(&o, "src/Help.tsx", &hits);
    assert_eq!(
        (app_hit.len(), help_hit.len()),
        (18, 4),
        "{app_missed:?} {help_missed:?}"
    );
    let codes: Vec<String> = gw.warnings().into_iter().map(|w| w.code).collect();
    assert_eq!(codes, vec!["no_sourcemap", "no_sourcemap"]);
}

#[tokio::test]
async fn real_turbopack_dev_chunk_maps_through_its_index_map() {
    // `next dev` (Turbopack): an index map with `file:///` sources.
    let project = std::path::PathBuf::from("C:/project");
    let files = [
        (project.join("app/Cart.tsx"), "app/Cart.tsx", NEXT_CART),
        (project.join("app/Help.tsx"), "app/Help.tsx", NEXT_HELP),
    ];
    let routes = vec![
        (
            "/_next/static/chunks/_04s_4ug-gu8vb._.js",
            testdata("turbopack-dev.js"),
        ),
        (
            "/_next/static/chunks/_04s_4ug-gu8vb._.js.map",
            testdata("turbopack-dev.js.map"),
        ),
    ];
    let (gw, nonce, o) = real_fixture(routes, &project, &project.join("app"), &files).await;
    let (_, _, js) = get_full(&gw, "/_next/static/chunks/_04s_4ug-gu8vb._.js").await;
    let hits = hit_all(&gw, &nonce, &js).await;
    let (_, cart_missed) = split_hits(&o, "app/Cart.tsx", &hits);
    let (_, help_missed) = split_hits(&o, "app/Help.tsx", &hits);
    assert!(cart_missed.is_empty(), "{cart_missed:?}");
    assert!(help_missed.is_empty(), "{help_missed:?}");
    assert!(gw.warnings().is_empty(), "{:?}", gw.warnings());
}
