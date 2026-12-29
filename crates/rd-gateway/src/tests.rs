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
        srcmap::base64_encode(identity_map(APP_JS, "app.ts").as_bytes())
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
    let c = srcmap::find_comment(&js).expect("a fresh map comment");
    let map = srcmap::SourceMap::parse(&srcmap::data_url(&c.url).unwrap()).unwrap();
    // `return n * 2;` is on line 4 of both the source and the output's code.
    let starts = srcmap::line_starts(&js);
    let at = js.find("return n * 2;").unwrap();
    let (line, col) = srcmap::position(&js, &starts, at);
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

// ---- proxy mode: streaming, caching and map changes ---------------------------

/// A gateway in proxy mode in front of `upstream`, with `files` (relative to
/// `web/`, each with its TypeScript text) as the originals.
async fn proxy_over(upstream: Router, files: &[(&str, &str)]) -> ProxyFixture {
    let dir = tempfile::tempdir().unwrap();
    let web = dir.path().join("web");
    let mut originals = Vec::new();
    for (rel, text) in files {
        let p = web.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        let scanned = rd_scan::scan_source("web", rel, rd_scan::Lang::TypeScript, text).unwrap();
        originals.push((p, scanned, text.to_string()));
    }
    let originals = Arc::new(Originals::new(originals));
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
        source_dir: web.clone(),
        root: web.join("src"),
        sourcemaps: true,
        keep_devtools_maps: false,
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

/// Send `method path` with extra headers; status, headers and body.
async fn send_with(
    gw: &Gateway,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> (u16, HeaderMap, Bytes) {
    let client = proxy::client();
    let mut req = hyper::Request::builder()
        .method(method)
        .uri(format!("{}{path}", gw.url()));
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = client
        .request(req.body(Full::new(Bytes::new())).unwrap())
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, headers, body)
}

/// Load `path`, record a hit on every counter in it, and return the
/// original block IDs those hits counted for.
async fn hit_everything(f: &ProxyFixture, path: &str) -> BTreeSet<String> {
    let (_, _, js) = get_full(&f.gw, path).await;
    let calls = counters(&js);
    f.gw.open_window("t_hits");
    let body = serde_json::to_vec(&calls).unwrap();
    let url = format!("/__relicdig/{}/hits", f.nonce);
    request(&f.gw, "POST", &url, Bytes::from(body)).await;
    f.gw.close_window().hits
}

fn block_ids(f: &ProxyFixture, suffix: &str) -> BTreeSet<String> {
    f.originals
        .by_suffix(suffix)
        .unwrap()
        .file
        .blocks
        .iter()
        .map(|b| b.id.clone())
        .collect()
}

#[tokio::test]
async fn proxy_streams_events_before_the_upstream_finishes() {
    use axum::http::header;
    use axum::response::IntoResponse;
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let release_rx = Arc::new(Mutex::new(Some(release_rx)));
    let upstream = Router::new().fallback(any(move |_: axum::extract::Request| {
        let release = release_rx.lock().unwrap().take();
        async move {
            let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
            tokio::spawn(async move {
                let _ = tx.send(Ok(Bytes::from_static(b"data: ready\n\n"))).await;
                if let Some(r) = release {
                    let _ = r.await;
                }
                let _ = tx.send(Ok(Bytes::from_static(b"data: bye\n\n"))).await;
            });
            (
                [(header::CONTENT_TYPE, "text/event-stream")],
                axum::body::Body::new(ChannelBody(rx)),
            )
                .into_response()
        }
    }));
    let f = proxy_over(upstream, &[]).await;
    let client = proxy::client();
    let req = hyper::Request::get(format!("{}/events", f.gw.url()))
        .body(Full::new(Bytes::new()))
        .unwrap();
    // Headers and the first event both arrive while the upstream still holds
    // the stream open.
    let resp = tokio::time::timeout(std::time::Duration::from_secs(5), client.request(req))
        .await
        .expect("the response is not held back until the stream ends")
        .unwrap();
    assert_eq!(resp.status(), 200);
    let mut body = resp.into_body();
    let first = tokio::time::timeout(std::time::Duration::from_secs(5), body.frame())
        .await
        .expect("the first event is not held back until the stream ends")
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    assert_eq!(&first[..], b"data: ready\n\n");
    release_tx.send(()).unwrap();
    let rest = body.collect().await.unwrap().to_bytes();
    assert_eq!(&rest[..], b"data: bye\n\n");
}

/// A response body fed from a channel, so a test controls when it ends.
struct ChannelBody(tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>);

impl hyper::body::Body for ChannelBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, std::io::Error>>> {
        self.0
            .poll_recv(cx)
            .map(|o| o.map(|r| r.map(hyper::body::Frame::data)))
    }
}

#[tokio::test]
async fn proxy_serves_an_oversized_script_unchanged() {
    use axum::http::header;
    use axum::response::IntoResponse;
    // One byte over the 64 MiB limit, ending in a function of ours.
    let mut big = vec![b' '; 64 << 20];
    big.extend_from_slice(APP_JS.as_bytes());
    let big = Bytes::from(big);
    let served = big.clone();
    let upstream = Router::new().fallback(any(move |_: axum::extract::Request| {
        let served = served.clone();
        async move { ([(header::CONTENT_TYPE, "text/javascript")], served).into_response() }
    }));
    let f = proxy_over(upstream, &[("src/app.ts", APP_TS)]).await;
    let (status, _, body) = send_with(&f.gw, "GET", "/src/app.js", &[]).await;
    assert_eq!(status, 200);
    assert_eq!(body.len(), big.len(), "every byte arrives");
    assert!(body == big, "served unchanged");
    let w = f.gw.warnings();
    assert!(
        w.iter()
            .any(|w| w.code == "not_instrumented" && w.message.contains("64 MiB")),
        "{w:?}"
    );
}

#[tokio::test]
async fn proxy_passes_validators_304_and_head_through() {
    use axum::http::header;
    use axum::response::IntoResponse;
    let seen: Arc<Mutex<Vec<HeaderMap>>> = Arc::default();
    let log = seen.clone();
    let upstream = Router::new().fallback(any(move |req: axum::extract::Request| {
        log.lock().unwrap().push(req.headers().clone());
        let fresh = req
            .headers()
            .get(header::IF_NONE_MATCH)
            .is_some_and(|v| v == "\"img1\"");
        async move {
            if fresh {
                return (StatusCode::NOT_MODIFIED, [(header::ETAG, "\"img1\"")]).into_response();
            }
            (
                [
                    (header::CONTENT_TYPE, "image/png"),
                    (header::ETAG, "\"img1\""),
                    (header::CONTENT_ENCODING, "gzip"),
                ],
                Bytes::from_static(b"not-really-gzip-png-bytes"),
            )
                .into_response()
        }
    }));
    let f = proxy_over(upstream, &[]).await;

    // First load: body, validator, length and encoding as the dev server sent them.
    let (status, headers, body) = send_with(
        &f.gw,
        "GET",
        "/src/logo.png",
        &[("accept-encoding", "gzip, zstd")],
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(headers.get("etag").unwrap(), "\"img1\"");
    assert_eq!(headers.get("content-encoding").unwrap(), "gzip");
    assert_eq!(headers.get("content-length").unwrap(), "25");
    assert_eq!(&body[..], b"not-really-gzip-png-bytes");
    // Only codings the gateway can decode are asked for.
    assert_eq!(
        seen.lock().unwrap()[0].get("accept-encoding").unwrap(),
        "gzip"
    );

    // Revalidation reaches the dev server and its 304 reaches the browser.
    let (status, _, body) = send_with(
        &f.gw,
        "GET",
        "/src/logo.png",
        &[("if-none-match", "\"img1\"")],
    )
    .await;
    assert_eq!(status, 304);
    assert!(body.is_empty());
    assert_eq!(
        seen.lock().unwrap()[1].get("if-none-match").unwrap(),
        "\"img1\""
    );

    // HEAD keeps its Content-Length.
    let (status, headers, _) = send_with(&f.gw, "HEAD", "/src/logo.png", &[]).await;
    assert_eq!(status, 200);
    assert_eq!(headers.get("content-length").unwrap(), "25");
}

#[tokio::test]
async fn proxy_refetches_a_script_the_browser_revalidates() {
    use axum::http::header;
    use axum::response::IntoResponse;
    let inline = format!(
        "{APP_JS}//# sourceMappingURL=data:application/json;base64,{}\n",
        srcmap::base64_encode(identity_map(APP_JS, "app.ts").as_bytes())
    );
    let calls: Arc<Mutex<Vec<bool>>> = Arc::default();
    let log = calls.clone();
    let upstream = Router::new().fallback(any(move |req: axum::extract::Request| {
        let conditional = req.headers().contains_key(header::IF_NONE_MATCH);
        log.lock().unwrap().push(conditional);
        let inline = inline.clone();
        async move {
            if conditional {
                return (StatusCode::NOT_MODIFIED, [(header::ETAG, "\"js1\"")]).into_response();
            }
            (
                [
                    (header::CONTENT_TYPE, "text/javascript"),
                    (header::ETAG, "\"js1\""),
                ],
                inline,
            )
                .into_response()
        }
    }));
    let f = proxy_over(upstream, &[("src/app.ts", APP_TS)]).await;
    // A browser holding an old, uninstrumented copy revalidates it.
    let (status, headers, body) = send_with(
        &f.gw,
        "GET",
        "/src/app.ts",
        &[("if-none-match", "\"js1\""), ("sec-fetch-dest", "script")],
    )
    .await;
    assert_eq!(
        status, 200,
        "the current version is fetched and instrumented"
    );
    assert_eq!(*calls.lock().unwrap(), [true, false]);
    let js = String::from_utf8(body.to_vec()).unwrap();
    assert_eq!(counters(&js).len(), 2, "{js}");
    assert!(headers.get("etag").is_none());
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
}

/// Two identical originals: which one a script counts for depends only on
/// its source map.
const SAME_TS: &str = "export function greet() {\n  return 'hello';\n}\n";
const SAME_JS: &str = "export function greet() {\n  return 'hello';\n}\n";

fn map_for(source: &str) -> String {
    let mut mappings = String::new();
    vlq(&mut mappings, 0);
    vlq(&mut mappings, 0);
    vlq(&mut mappings, 0);
    vlq(&mut mappings, 0);
    serde_json::json!({
        "version": 3, "sources": [source], "sourcesContent": [SAME_TS], "names": [], "mappings": mappings
    })
    .to_string()
}

#[tokio::test]
async fn proxy_follows_an_external_map_that_changes_under_the_same_script() {
    use axum::http::header;
    use axum::response::IntoResponse;
    let script = format!("{SAME_JS}//# sourceMappingURL=bundle.js.map\n");
    let source: Arc<Mutex<&'static str>> = Arc::new(Mutex::new("a.ts"));
    let current = source.clone();
    let upstream = Router::new().fallback(any(move |req: axum::extract::Request| {
        let script = script.clone();
        let src = *current.lock().unwrap();
        async move {
            match req.uri().path() {
                "/src/bundle.js" => {
                    ([(header::CONTENT_TYPE, "text/javascript")], script).into_response()
                }
                "/src/bundle.js.map" => {
                    ([(header::CONTENT_TYPE, "application/json")], map_for(src)).into_response()
                }
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }));
    let f = proxy_over(upstream, &[("src/a.ts", SAME_TS), ("src/b.ts", SAME_TS)]).await;
    let a = block_ids(&f, "src/a.ts");
    let b = block_ids(&f, "src/b.ts");
    assert_ne!(a, b);

    assert_eq!(hit_everything(&f, "/src/bundle.js").await, a);
    // Same script bytes, new map: the hits now belong to b.ts only.
    *source.lock().unwrap() = "b.ts";
    assert_eq!(hit_everything(&f, "/src/bundle.js").await, b);
    assert!(f.gw.warnings().is_empty(), "{:?}", f.gw.warnings());
}

#[tokio::test]
async fn proxy_instruments_once_a_missing_map_becomes_available() {
    use axum::http::header;
    use axum::response::IntoResponse;
    let script = format!("{SAME_JS}//# sourceMappingURL=late.js.map\n");
    let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let up_ready = ready.clone();
    let upstream = Router::new().fallback(any(move |req: axum::extract::Request| {
        let script = script.clone();
        let ok = up_ready.load(std::sync::atomic::Ordering::SeqCst);
        async move {
            match req.uri().path() {
                "/src/late.js" => {
                    ([(header::CONTENT_TYPE, "text/javascript")], script).into_response()
                }
                "/src/late.js.map" if ok => (
                    [(header::CONTENT_TYPE, "application/json")],
                    map_for("a.ts"),
                )
                    .into_response(),
                _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            }
        }
    }));
    let f = proxy_over(upstream, &[("src/a.ts", SAME_TS)]).await;
    // The map fails: nothing can be tied to a.ts, so the script is left alone.
    let (_, _, first) = get_full(&f.gw, "/src/late.js").await;
    assert!(counters(&first).is_empty(), "{first}");
    // The dev server recovers: the same script is now instrumented.
    ready.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        hit_everything(&f, "/src/late.js").await,
        block_ids(&f, "src/a.ts")
    );
}

#[tokio::test]
async fn proxy_preserves_versioned_map_queries_for_coverage() {
    use axum::http::header;
    use axum::response::IntoResponse;

    // Both files contain the same code. Dropping the query returns a valid
    // default map, silently crediting a.ts instead of b.ts.
    let upstream = Router::new().fallback(any(|req: axum::extract::Request| async move {
        match req.uri().path() {
            "/src/bundle.js" => (
                [(header::CONTENT_TYPE, "text/javascript")],
                format!(
                    "{SAME_JS}//# sourceMappingURL=./bundle.map?build=b.ts&dir=x/y&v=%23#ignored\n"
                ),
            )
                .into_response(),
            "/src/bundle.map" => {
                let source = if req.uri().query() == Some("build=b.ts&dir=x/y&v=%23") {
                    "b.ts"
                } else {
                    "a.ts"
                };
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    map_for(source),
                )
                    .into_response()
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }));
    let f = proxy_over(upstream, &[("src/a.ts", SAME_TS), ("src/b.ts", SAME_TS)]).await;
    let expected = block_ids(&f, "src/b.ts");
    assert!(!expected.is_empty());
    for _ in 0..2 {
        assert_eq!(hit_everything(&f, "/src/bundle.js").await, expected);
    }
    assert!(f.gw.warnings().is_empty());
}
