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
        "version": 3, "sources": [source], "sourcesContent": [APP_TS], "names": [], "mappings": mappings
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
    let gz = {
        use std::io::Write as _;
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(inline.as_bytes()).unwrap();
        e.finish().unwrap()
    };
    let upstream = Router::new().fallback(any(move |req: axum::extract::Request| {
        let (inline, external, map, gz) = (inline.clone(), external.clone(), map.clone(), gz.clone());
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
