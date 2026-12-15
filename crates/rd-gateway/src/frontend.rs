// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Proxy mode: the gateway fronts a dev or preview server (Vite, webpack dev
//! server, Next.js). HTML gets the prelude, with room made for it in any
//! Content-Security-Policy; JavaScript gets counters on the generated blocks
//! that its source map ties to files under `frontend.root`, each registered
//! as an alias of the innermost original block; WebSocket upgrades (HMR) pass
//! through.
//!
//! Source maps may be plain or index maps (Turbopack). Modules inside
//! webpack's `eval("…")` strings are decoded, instrumented through their
//! inline map (or, with plain `eval`, by name against the file their
//! `sourceURL` names) and put back. Next.js's HMR socket is read too (see
//! `hmr`). Scripts with nothing of ours pass through and are counted by
//! reason for the run-level warnings.
//!
//! A file edited after the scan (hot reloading) counts by block name: the
//! map's `sourcesContent` must then equal the file on disk.

use std::collections::HashSet;
use std::io::Read as _;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Full};
use hyper_util::rt::TokioIo;
use rd_model::RequestRecord;
use rd_scan::Lang;
use rd_srcmap::{self as srcmap, SourceMap, SourceRef};
use serde_json::Value;

use crate::instrument::{inject_prelude, insert_prelude, instrument_js_opts};
use crate::proxy::{InflightGuard, add_trace_headers, error_chain, send, trace_context};
use crate::{FrontendStats, Inner, Original, Pending, ProxyConfig, csp, hmr, route_matches};

/// Largest body the gateway buffers or decodes (64 MiB).
const MAX_BODY: usize = 64 << 20;

const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

fn strip_hop_by_hop(headers: &mut HeaderMap) {
    for h in HOP_BY_HOP {
        headers.remove(*h);
    }
}

fn is_upgrade(headers: &HeaderMap) -> bool {
    headers
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !v.is_empty())
        && headers
            .get_all(header::CONNECTION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|v| {
                v.split(',')
                    .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
            })
}

/// The upstream's `host:port` and whether it is this machine.
#[derive(Debug, Clone)]
pub(crate) struct Upstream {
    pub authority: String,
    pub loopback: bool,
}

/// Parse `http://host:port[/...]`.
pub(crate) fn parse_upstream(url: &str) -> Result<Upstream, String> {
    let rest = if let Some(r) = url.strip_prefix("http://") {
        r
    } else if url.starts_with("https://") {
        return Err(format!(
            "`{url}`: proxy mode needs the dev server's plain http:// address (TLS upstreams are not supported)"
        ));
    } else {
        return Err(format!("`{url}` is not an http:// URL"));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err(format!("`{url}` has no host"));
    }
    let host = if let Some(stripped) = authority.strip_prefix('[') {
        stripped.split(']').next().unwrap_or_default()
    } else {
        authority
            .rsplit_once(':')
            .map(|(h, _)| h)
            .unwrap_or(authority)
    };
    let loopback = host == "localhost" || host == "::1" || host.starts_with("127.");
    let authority = if authority.contains(':') && !authority.ends_with(']') {
        authority.to_string()
    } else {
        format!("{authority}:80")
    };
    Ok(Upstream {
        authority,
        loopback,
    })
}

fn set_host(headers: &mut HeaderMap, up: &Upstream) {
    // A loopback dev server sees the gateway's own host, so any absolute URL
    // it builds points back at the gateway; anything else gets its own name.
    if !up.loopback || !headers.contains_key(header::HOST) {
        if let Ok(v) = HeaderValue::from_str(&up.authority) {
            headers.insert(header::HOST, v);
        }
    }
}

/// A Next.js dev resource (`/_next/…`, `/__nextjs…`, the HMR socket),
/// matched as Next.js matches them: anywhere in the path, for a `basePath`.
fn next_internal(path: &str) -> bool {
    path.contains("/_next") || path.contains("/__nextjs")
}

/// Next.js refuses its dev resources to an Origin that is not localhost or
/// in `allowedDevOrigins`, and the page then never hydrates; the gateway is
/// `127.0.0.1`. Those requests get `Origin: <scheme>://localhost:<upstream
/// port>` when they come from the gateway's own pages: the Origin names the
/// host and port the request was sent to (its `Host`). Any other Origin is
/// left as it is, so Next.js still refuses other sites. Other paths keep
/// their Origin: server actions compare it with the Host.
///
/// Call it before `set_host`, which may change the Host.
fn rewrite_dev_origin(headers: &mut HeaderMap, path: &str, up: &Upstream) {
    if !next_internal(path) {
        return;
    }
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return;
    };
    // `null` has no host to change.
    let Some((scheme, authority)) = origin.split_once("://") else {
        return;
    };
    let own_page = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|host| host.eq_ignore_ascii_case(authority.trim_end_matches('/')));
    if !own_page {
        return;
    }
    let port = up
        .authority
        .rsplit_once(':')
        .map(|(_, p)| p)
        .unwrap_or("80");
    if let Ok(v) = HeaderValue::from_str(&format!("{scheme}://localhost:{port}")) {
        headers.insert(header::ORIGIN, v);
    }
}

/// The linked backend's in-flight count and request record for one request.
fn linked_request<'a>(
    inner: &'a Inner,
    cfg: &ProxyConfig,
    method: &Method,
    path: &str,
    headers: &mut HeaderMap,
) -> Option<InflightGuard<'a>> {
    let name = cfg.linked_backend.as_deref()?;
    // Next.js's own requests (chunks, the dev overlay's stack frames) are not
    // the test's: in flight for the settle window, but not recorded.
    if next_internal(path) {
        return Some(InflightGuard::begin(inner, None));
    }
    let routed = inner
        .cfg
        .backends
        .iter()
        .filter(|b| b.name == name)
        .flat_map(|b| &b.prefixes)
        .any(|p| route_matches(p, path));
    let recorded = !matches!(*method, Method::GET | Method::HEAD) || routed;
    if !recorded {
        return Some(InflightGuard::begin(inner, None));
    }
    let (test_id, traceparent) = trace_context(inner);
    add_trace_headers(headers, &traceparent, &test_id);
    Some(InflightGuard::begin(
        inner,
        Some(Pending {
            test_id,
            started: Instant::now(),
            method: method.to_string(),
            path: path.to_string(),
            backend: name.to_string(),
            traceparent,
        }),
    ))
}

pub(crate) async fn proxy(inner: &Arc<Inner>, cfg: &ProxyConfig, req: Request<Body>) -> Response {
    let Some(up) = inner.upstream.clone() else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    if is_upgrade(req.headers()) {
        return tunnel(inner, &up, req).await;
    }
    let started = Instant::now();
    let (parts, body) = req.into_parts();
    let path = parts.uri.path().to_string();
    let pq = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());
    let body = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(b) => b,
        Err(_) => {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                "request body too large for the RelicDig gateway",
            )
                .into_response();
        }
    };
    let mut headers = parts.headers.clone();
    strip_hop_by_hop(&mut headers);
    // Always get a full body back, so what the browser caches is instrumented.
    for h in [
        "if-none-match",
        "if-modified-since",
        "if-match",
        "if-unmodified-since",
        "if-range",
    ] {
        headers.remove(h);
    }
    headers.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    rewrite_dev_origin(&mut headers, &path, &up);
    set_host(&mut headers, &up);
    let linked = linked_request(inner, cfg, &parts.method, &path, &mut headers);
    let record = |status: u16| RequestRecord {
        method: parts.method.to_string(),
        path: path.clone(),
        status,
        ms: started.elapsed().as_millis() as u64,
        backend: cfg.linked_backend.clone().unwrap_or_default(),
        traceparent: headers
            .get("traceparent")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string(),
    };
    let finish = |status: u16| {
        if let Some(g) = &linked {
            g.finish(record(status));
        }
    };
    let Ok(uri) = format!("http://{}{}", up.authority, pq).parse::<hyper::Uri>() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let make = || {
        let mut builder = hyper::Request::builder()
            .method(parts.method.clone())
            .uri(uri.clone())
            .version(hyper::Version::HTTP_11);
        if let Some(h) = builder.headers_mut() {
            *h = headers.clone();
        }
        builder.body(Full::new(body.clone())).ok()
    };
    tracing::debug!(path = %pq, "dev server request");
    let resp = match send(inner, "dev server", &parts.method, &pq, make).await {
        Ok(r) => r,
        Err(why) => {
            dev_server_error(inner, &parts.method, &path, &why);
            finish(502);
            return (
                StatusCode::BAD_GATEWAY,
                "RelicDig gateway: the frontend dev server is unreachable",
            )
                .into_response();
        }
    };
    let (mut rparts, rbody) = resp.into_parts();
    let bytes = match rbody.collect().await {
        Ok(c) => c.to_bytes(),
        Err(e) => {
            let why = error_chain(&e);
            tracing::warn!(method = %parts.method, path = %pq, error = %why, "dev server response failed");
            dev_server_error(inner, &parts.method, &path, &why);
            finish(502);
            return (StatusCode::BAD_GATEWAY, "dev server response failed").into_response();
        }
    };
    finish(rparts.status.as_u16());
    drop(linked);
    strip_hop_by_hop(&mut rparts.headers);
    rparts.headers.remove(header::CONTENT_LENGTH);
    tracing::debug!(path = %pq, status = rparts.status.as_u16(), bytes = bytes.len(), ms = started.elapsed().as_millis() as u64, "dev server response");

    let ctype = rparts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let is_html = ctype.starts_with("text/html");
    let is_js = ctype.contains("javascript")
        || ctype.contains("ecmascript")
        || (ctype.is_empty() && has_js_ext(&path));
    if !rparts.status.is_success() || parts.method == Method::HEAD || !(is_html || is_js) {
        return Response::from_parts(rparts, Body::from(bytes));
    }
    let decoded = match decode(&rparts.headers, &bytes) {
        Ok(Some(d)) => Bytes::from(d),
        Ok(None) => bytes.clone(),
        Err(e) => {
            inner.warn("not_instrumented", &path, &format!("{path}: {e}"));
            return Response::from_parts(rparts, Body::from(bytes));
        }
    };
    let new_body = if is_html {
        Some(html(inner, &mut rparts.headers, &decoded))
    } else {
        js(inner, &up, &path, decoded).await
    };
    match new_body {
        Some(b) => {
            for h in [
                header::CONTENT_ENCODING,
                header::ETAG,
                header::LAST_MODIFIED,
            ] {
                rparts.headers.remove(h);
            }
            rparts
                .headers
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            Response::from_parts(rparts, Body::from(b))
        }
        None => Response::from_parts(rparts, Body::from(bytes)),
    }
}

/// A dev server request that failed for good (the browser gets a 502).
/// `path` has no query: the samples go into results.json, summary.md and
/// the pull request comment, and a query can hold a token.
fn dev_server_error(inner: &Inner, method: &Method, path: &str, why: &str) {
    let test = inner.window_ids().map(|(t, _)| t);
    let sample = match test {
        Some(t) if !t.is_empty() => format!("{method} {path} (test {t}): {why}"),
        _ => format!("{method} {path}: {why}"),
    };
    inner.count(|s| {
        s.dev_server_errors += 1;
        if s.error_samples.len() < FrontendStats::SAMPLES {
            s.error_samples.push(sample);
        }
    });
}

fn has_js_ext(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".js") || p.ends_with(".mjs") || p.ends_with(".cjs")
}

/// Undo `Content-Encoding`. `Ok(None)` when the body is not encoded.
fn decode(headers: &HeaderMap, body: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let Some(enc) = headers
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
    else {
        return Ok(None);
    };
    let enc = enc.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    let limit = MAX_BODY as u64 + 1;
    let res = match enc.as_str() {
        "" | "identity" => return Ok(None),
        "gzip" | "x-gzip" => flate2::read::MultiGzDecoder::new(body)
            .take(limit)
            .read_to_end(&mut out),
        "deflate" => {
            // RFC 9110 says zlib; some servers send raw deflate.
            match flate2::read::ZlibDecoder::new(body)
                .take(limit)
                .read_to_end(&mut out)
            {
                Ok(n) => Ok(n),
                Err(_) => {
                    out.clear();
                    flate2::read::DeflateDecoder::new(body)
                        .take(limit)
                        .read_to_end(&mut out)
                }
            }
        }
        "br" => brotli_decompressor::Decompressor::new(body, 4096)
            .take(limit)
            .read_to_end(&mut out),
        other => return Err(format!("unsupported content-encoding `{other}`")),
    };
    res.map_err(|e| format!("cannot decode {enc} body: {e}"))?;
    if out.len() > MAX_BODY {
        return Err("decoded body larger than 64 MiB".into());
    }
    Ok(Some(out))
}

fn html(inner: &Inner, headers: &mut HeaderMap, body: &[u8]) -> Bytes {
    inner.count(|s| s.pages += 1);
    let text = String::from_utf8_lossy(body);
    let policies: Vec<String> = headers
        .get_all(header::CONTENT_SECURITY_POLICY)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(|p| csp::allow_prelude(p, &inner.prelude_hash))
        .collect();
    if !policies.is_empty() {
        headers.remove(header::CONTENT_SECURITY_POLICY);
        for p in policies {
            if let Ok(v) = HeaderValue::from_str(&p) {
                headers.append(header::CONTENT_SECURITY_POLICY, v);
            }
        }
    }
    let text = if text
        .to_ascii_lowercase()
        .contains("content-security-policy")
    {
        csp::rewrite_meta(&text, &inner.prelude_hash)
    } else {
        text.into_owned()
    };
    Bytes::from(inject_prelude(&text, &inner.prelude))
}

/// Paths that are never the app's own code.
fn library_path(path: &str) -> bool {
    path.contains("/node_modules/")
        || path.starts_with("/@vite/")
        || path.starts_with("/@react-refresh")
        || path.starts_with("/@id/")
        || path.starts_with("/__vite")
        || path.starts_with("/_next/static/chunks/webpack")
}

/// Why a script was passed through without counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Skip {
    Library,
    NotUtf8,
    /// No source map, and the URL is not a scanned file.
    NoMap,
    /// A map comment, but the map could not be loaded or read.
    MapUnreadable,
    /// No map source is a scanned file.
    NotOurs,
    /// No generated block maps to a scanned block.
    NoBlock,
    ScanError,
}

impl Skip {
    fn count(self, s: &mut FrontendStats, path: &str) {
        match self {
            Skip::Library => s.library += 1,
            Skip::NotUtf8 => s.not_utf8 += 1,
            Skip::NoMap => {
                s.no_map += 1;
                if path.starts_with("/_next/static/") {
                    s.next_no_map += 1;
                }
            }
            Skip::MapUnreadable => s.map_unreadable += 1,
            Skip::NotOurs => s.not_ours += 1,
            Skip::NoBlock => s.no_block += 1,
            Skip::ScanError => s.scan_error += 1,
        }
    }
}

/// What instrumenting one script or module gave: the block ID each
/// generated block of its registry slot counts for, the new text, and (with
/// `keep_devtools_maps`) its source map moved past the counters.
pub(crate) struct Instr {
    pub ids: Vec<Option<String>>,
    pub text: String,
    pub map: Option<Value>,
}

pub(crate) type Done = Result<Instr, Skip>;

/// Reserve a registry slot; an unused one is harmless.
pub(crate) fn reserve(inner: &Inner) -> Option<u32> {
    let mut reg = inner.registry.write().ok()?;
    reg.files.push(Vec::new());
    Some((reg.files.len() - 1) as u32)
}

/// Give a reserved slot its block IDs.
pub(crate) fn fill(inner: &Inner, idx: u32, ids: Vec<Option<String>>) {
    if let Ok(mut reg) = inner.registry.write() {
        if let Some(slot) = reg.files.get_mut(idx as usize) {
            *slot = ids;
        }
    }
}

/// Run CPU work (parsing, scanning, instrumenting) on tokio's blocking
/// threads, so the runtime goes on serving other requests. None if the job
/// panicked or the gateway is not in proxy mode.
async fn off_runtime<T: Send + 'static>(
    inner: &Arc<Inner>,
    job: impl FnOnce(&Inner, &ProxyConfig) -> T + Send + 'static,
) -> Option<T> {
    let inner = inner.clone();
    tokio::task::spawn_blocking(move || {
        let cfg = inner.cfg.proxy.as_ref()?;
        Some(job(&inner, cfg))
    })
    .await
    .ok()
    .flatten()
}

/// The cached outcome for this version of a script: `Some(None)` when it is
/// served unchanged.
fn cached(inner: &Inner, path: &str, key: &str) -> Option<Option<Bytes>> {
    inner.registry.read().ok()?.scripts.get(path, key)
}

/// The cache key of one version of a script: sha256(path + content).
fn script_key(path: &str, data: &[u8]) -> String {
    let mut key_input = Vec::with_capacity(path.len() + 1 + data.len());
    key_input.extend_from_slice(path.as_bytes());
    key_input.push(0);
    key_input.extend_from_slice(data);
    rd_model::sha256_hex(&key_input)
}

/// Scripts larger than this are hashed off the async runtime.
const HASH_INLINE: usize = 256 << 10;

async fn js(inner: &Arc<Inner>, up: &Upstream, path: &str, data: Bytes) -> Option<Bytes> {
    let key = if data.len() > HASH_INLINE {
        let (p, d) = (path.to_string(), data.clone());
        tokio::task::spawn_blocking(move || script_key(&p, &d))
            .await
            .ok()?
    } else {
        script_key(path, &data)
    };
    if let Some(done) = cached(inner, path, &key) {
        return done;
    }
    // Requests for a script that is being instrumented wait for that result
    // instead of doing the work (and taking registry slots) again.
    let cell = {
        let mut pending = inner.pending_scripts.lock().ok()?;
        pending.entry(key.clone()).or_default().clone()
    };
    let out = cell
        .get_or_init(|| new_script(inner, up, path, &key, data))
        .await
        .clone();
    if let Ok(mut pending) = inner.pending_scripts.lock() {
        if pending.get(&key).is_some_and(|c| Arc::ptr_eq(c, &cell)) {
            pending.remove(&key);
        }
    }
    out
}

/// Instrument a script version not seen before, and cache the outcome.
async fn new_script(
    inner: &Arc<Inner>,
    up: &Upstream,
    path: &str,
    key: &str,
    data: Bytes,
) -> Option<Bytes> {
    // Finished by another request since this one looked in the cache.
    if let Some(done) = cached(inner, path, key) {
        return done;
    }
    inner.count(|s| s.scripts += 1);
    let body = match instrument(inner, up, path, data).await {
        Ok((idx, done)) => {
            fill(inner, idx, done.ids);
            inner.count(|s| s.instrumented += 1);
            Some(Bytes::from(done.text))
        }
        Err(skip) => {
            tracing::debug!(%path, reason = ?skip, "script passed through");
            inner.count(|s| skip.count(s, path));
            None
        }
    };
    if let Ok(mut reg) = inner.registry.write() {
        reg.scripts.put(path, key.to_string(), body.clone());
    }
    body
}

/// `text` with the map comment (if any) blanked out, same length, so every
/// offset holds.
fn blank_comment(text: &str, comment: Option<&srcmap::MapComment>) -> String {
    match comment {
        Some(c) => {
            let mut t = String::with_capacity(text.len());
            t.push_str(&text[..c.start]);
            t.extend(std::iter::repeat_n(' ', c.end - c.start));
            t.push_str(&text[c.end..]);
            t
        }
        None => text.to_string(),
    }
}

/// `text` with a fresh map comment for `map`, when there is one.
fn with_comment(mut text: String, map: Option<Value>) -> String {
    if let Some(json) = map.and_then(|m| serde_json::to_vec(&m).ok()) {
        text.push_str("\n//# sourceMappingURL=data:application/json;base64,");
        text.push_str(&srcmap::base64_encode(&json));
        text.push('\n');
    }
    text
}

/// The registry slot of a script, its instrumented text and the block ID
/// each generated block counts for. The decoding, parsing and scanning run
/// off the async runtime; only the map fetch runs on it.
async fn instrument(
    inner: &Arc<Inner>,
    up: &Upstream,
    path: &str,
    data: Bytes,
) -> Result<(u32, Instr), Skip> {
    // 1. UTF-8 and library checks, webpack `eval` modules, else the map comment.
    enum First {
        Done(Result<(u32, Instr), Skip>),
        Map(u32, Arc<str>, Option<srcmap::MapComment>),
    }
    let first = {
        let path = path.to_string();
        off_runtime(inner, move |inner, cfg| {
            let Ok(text) = std::str::from_utf8(&data) else {
                return First::Done(Err(Skip::NotUtf8));
            };
            if library_path(&path) {
                return First::Done(Err(Skip::Library));
            }
            let Some(idx) = reserve(inner) else {
                return First::Done(Err(Skip::ScanError));
            };
            match eval_chunk(inner, cfg, &path, text) {
                Some(done) => First::Done(done.map(|d| (idx, d))),
                None => First::Map(idx, Arc::from(text), srcmap::find_comment(text)),
            }
        })
        .await
        .ok_or(Skip::ScanError)?
    };
    let (idx, text, comment) = match first {
        First::Done(done) => return done,
        First::Map(idx, text, comment) => (idx, text, comment),
    };
    let sourcemaps = inner.cfg.proxy.as_ref().is_some_and(|c| c.sourcemaps);
    // 2. The map's bytes (fetched from the dev server, or still in a data: URL).
    let map = match (&comment, sourcemaps) {
        (Some(c), true) => map_bytes(inner, up, path, &c.url).await,
        _ => None,
    };
    // 3. Counters.
    let path = path.to_string();
    off_runtime(inner, move |inner, cfg| {
        let map = map.and_then(|(bytes, base)| {
            let bytes = match bytes {
                MapBytes::Fetched(b) => b,
                MapBytes::DataUrl(url) => srcmap::data_url(&url)?,
            };
            SourceMap::parse(&bytes).map(|m| (m, base))
        });
        let text = blank_comment(&text, comment.as_ref());
        let prelude = Some(inner.prelude.as_str());
        match map {
            Some((map, base)) => {
                with_map(inner, cfg, &path, &text, &map, &base, idx, prelude).map(|d| Instr {
                    text: with_comment(d.text, d.map),
                    map: None,
                    ids: d.ids,
                })
            }
            None => {
                let had_comment = comment.is_some() && cfg.sourcemaps;
                let orig = original_for_url(cfg, &path);
                let served = format!("served as {path}");
                without_map(inner, cfg, &served, &text, orig, had_comment, idx, prelude).map_err(
                    |e| {
                        if had_comment && e == Skip::NoMap {
                            Skip::MapUnreadable
                        } else {
                            e
                        }
                    },
                )
            }
        }
    })
    .await
    .unwrap_or(Err(Skip::ScanError))
    .map(|d| (idx, d))
}

/// Text compared with the file on disk: no BOM, `\n` line ends.
fn norm(s: &str) -> String {
    s.trim_start_matches('\u{feff}').replace("\r\n", "\n")
}

/// A map source that is a scanned file, and the copy the served code was
/// built from when the file was edited after the scan.
struct Src<'a> {
    scanned: &'a Original,
    edited: Option<Arc<Original>>,
}

impl Src<'_> {
    fn orig(&self) -> &Original {
        self.edited.as_deref().unwrap_or(self.scanned)
    }

    /// Whether a block ID of [`Src::orig`] is one the run knows: an edit can
    /// add, rename or remove blocks.
    fn counts(&self, id: &str) -> bool {
        self.edited.is_none() || self.scanned.file.blocks.iter().any(|b| b.id == id)
    }
}

/// The file on disk scanned again, when it now holds `content`: it was
/// edited after the scan (hot reloading while `relicdig serve` runs). Its
/// blocks keep their IDs where their names do. Only the newest copy per file
/// is kept. None when the disk copy differs too.
fn edited(inner: &Inner, o: &Original, content: &str) -> Option<Arc<Original>> {
    let want = norm(content);
    let key = path_key(&o.abs);
    if let Some(e) = inner.registry.read().ok()?.edited.get(&key) {
        if norm(&e.text) == want {
            return Some(e.clone());
        }
    }
    let disk = std::fs::read_to_string(&o.abs).ok()?;
    if norm(&disk) != want {
        return None;
    }
    let mut file = rd_scan::scan_source(&o.file.source, &o.file.path, o.file.lang, &disk).ok()?;
    if let Some(scope) = &o.file.scope {
        file.rescope(scope);
    }
    let e = Arc::new(Original::new(o.abs.clone(), file, disk));
    inner.registry.write().ok()?.edited.insert(key, e.clone());
    inner.warn(
        "source_edited",
        &o.file.path,
        &format!(
            "{}: changed on disk after the scan; blocks in its new code were matched by name to the scanned copy, whose lines the report shows",
            o.file.path
        ),
    );
    Some(e)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn with_map(
    inner: &Inner,
    cfg: &ProxyConfig,
    path: &str,
    text: &str,
    map: &SourceMap,
    base: &str,
    idx: u32,
    prelude: Option<&str>,
) -> Done {
    let ours: Vec<Option<Src<'_>>> = (0..map.sources.len())
        .map(|i| {
            if map.is_ignored(i) {
                return None;
            }
            let o = resolve_source(cfg, base, &map.source_path(i)?)?;
            let mut src = Src {
                scanned: o,
                edited: None,
            };
            if let Some(Some(content)) = map.sources_content.get(i) {
                if norm(content) != norm(&o.text) {
                    src.edited = edited(inner, o, content);
                    if src.edited.is_none() {
                        inner.warn(
                            "source_mismatch",
                            &o.file.path,
                            &format!(
                                "{}: the dev server's copy differs from the file on disk; its blocks were not counted from {path}",
                                o.file.path
                            ),
                        );
                        return None;
                    }
                }
            }
            Some(src)
        })
        .collect();
    if ours.iter().all(Option::is_none) {
        return Err(Skip::NotOurs);
    }
    let generated = match rd_scan::scan_generated(&cfg.source, path, Lang::JavaScript, text) {
        Ok(g) => g,
        Err(e) => {
            inner.warn("not_instrumented", path, &format!("{path}: {e}"));
            return Err(Skip::ScanError);
        }
    };
    let starts = srcmap::line_starts(text);
    // Where a generated position came from, as (map source, byte).
    let original_at = |pos: usize, shifted: bool| -> Option<(&Src<'_>, usize)> {
        let (line, col) = srcmap::position(text, &starts, pos);
        let (src, oline, ocol) = if shifted {
            map.lookup_shifted(line, col)?
        } else {
            map.lookup(line, col)?
        };
        let src = ours.get(src as usize)?.as_ref()?;
        let orig = src.orig();
        Some((src, srcmap::byte_at(&orig.text, &orig.starts, oline, ocol)?))
    };
    let ids: Vec<Option<String>> = generated
        .blocks
        .iter()
        .map(|b| {
            // 1. The block's own start lands on the start of an original block
            //    of the same kind: that block.
            if let Some((src, byte)) = original_at(b.start_byte, true) {
                if let Some(o) = src
                    .orig()
                    .file
                    .blocks
                    .iter()
                    .rev()
                    .find(|o| o.start_byte == byte && o.kind == b.kind)
                {
                    return src.counts(&o.id).then(|| o.id.clone());
                }
            }
            // 2. Else the innermost original block around its first statement
            //    (transforms may insert unmapped code there, e.g. React
            //    Refresh's `_s()`), then around its start.
            original_at(b.probe, false)
                .or_else(|| original_at(b.start_byte, false))
                .and_then(|(src, byte)| {
                    src.orig()
                        .innermost(byte)
                        .filter(|id| src.counts(id))
                        .map(str::to_string)
                })
        })
        .collect();
    if ids.iter().all(Option::is_none) {
        return Err(Skip::NoBlock);
    }
    let mask: Vec<bool> = ids.iter().map(Option::is_some).collect();
    let inst = instrument_js_opts(text, &generated, idx, prelude, Some(&mask));
    let map = cfg.keep_devtools_maps.then(|| {
        // Move every mapping by the text inserted before it.
        let new_starts = srcmap::line_starts(&inst.text);
        let shift = |line: u32, col: u32| -> (u32, u32) {
            match srcmap::byte_at(text, &starts, line, col) {
                Some(b) => srcmap::position(&inst.text, &new_starts, inst.shift(b)),
                None => (line, col),
            }
        };
        map.rewritten(shift)
    });
    Ok(Instr {
        ids,
        text: inst.text,
        map,
    })
}

/// No usable map: the served code is matched to `orig` by block names.
/// `served` says where the code came from, for the warning.
#[allow(clippy::too_many_arguments)]
fn without_map(
    inner: &Inner,
    cfg: &ProxyConfig,
    served: &str,
    text: &str,
    orig: Option<&Original>,
    had_comment: bool,
    idx: u32,
    prelude: Option<&str>,
) -> Done {
    let orig = orig.ok_or(Skip::NoMap)?;
    let generated = rd_scan::scan_generated(&cfg.source, &orig.file.path, Lang::JavaScript, text)
        .map_err(|_| Skip::ScanError)?;
    let known: HashSet<&str> = orig.file.blocks.iter().map(|b| b.id.as_str()).collect();
    let ids: Vec<Option<String>> = generated
        .blocks
        .iter()
        .map(|b| known.contains(b.id.as_str()).then(|| b.id.clone()))
        .collect();
    if ids.iter().all(Option::is_none) {
        return Err(Skip::NoBlock);
    }
    if norm(text).trim_end() != norm(&orig.text).trim_end() {
        let why = if had_comment {
            "its source map could not be read"
        } else if cfg.sourcemaps {
            "it has no source map"
        } else {
            "frontend.sourcemaps is off"
        };
        inner.warn(
            "no_sourcemap",
            &orig.file.path,
            &format!(
                "{}: {served}, which differs from the file on disk and {why}; blocks were matched by name, so lines may be off",
                orig.file.path
            ),
        );
    }
    let mask: Vec<bool> = ids.iter().map(Option::is_some).collect();
    let inst = instrument_js_opts(text, &generated, idx, prelude, Some(&mask));
    Ok(Instr {
        ids,
        text: inst.text,
        map: None,
    })
}

// ---- webpack `eval` modules -------------------------------------------------

/// A module URL that is library or bundler code.
fn library_url(url: &str) -> bool {
    url.contains("node_modules") || url.contains("(webpack)")
}

/// The last `sourceURL=` in a module, still JSON-escaped in `raw`.
fn last_source_url(text: &str) -> Option<&str> {
    let at = text.rfind("sourceURL=")? + "sourceURL=".len();
    let rest = &text[at..];
    let end = rest.find(['\\', '"', '\n', '\r']).unwrap_or(rest.len());
    let url = rest[..end].trim();
    (!url.is_empty()).then_some(url)
}

/// A fast first look at `eval("…")` / `eval(f.g("…"))` literals, from the
/// bytes alone, with each module's `sourceURL`.
fn raw_eval_modules(text: &str) -> Vec<Option<&str>> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    for (at, _) in text.match_indices("eval(") {
        let mut j = at + 5;
        let callee = j;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'_' | b'$' | b'.')) {
            j += 1;
        }
        if j > callee {
            if b.get(j) != Some(&b'(') {
                continue;
            }
            j += 1;
        }
        if b.get(j) != Some(&b'"') {
            continue;
        }
        let start = j;
        j += 1;
        while j < b.len() && b[j] != b'"' {
            j += if b[j] == b'\\' { 2 } else { 1 };
        }
        let end = (j + 1).min(b.len());
        out.push(text.get(start..end).and_then(last_source_url));
    }
    out
}

/// webpack's `eval` devtools put each module in a JSON string inside
/// `eval("…")`, or `eval(__webpack_require__.ts("…"))` with Trusted Types
/// (Next.js). Each module of ours gets its own registry slot and counters,
/// and the chunk the prelude once. `None` when the chunk has no such module.
fn eval_chunk(inner: &Inner, cfg: &ProxyConfig, path: &str, text: &str) -> Option<Done> {
    if !text.contains("eval(") {
        return None;
    }
    // Library chunks (Next.js main-app.js is 14 MB of node_modules modules)
    // are decided from the bytes, without parsing.
    let urls: Vec<&str> = raw_eval_modules(text).into_iter().flatten().collect();
    if urls.is_empty() {
        return None;
    }
    if urls.iter().all(|u| library_url(u)) {
        return Some(Err(Skip::Library));
    }
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut modules = 0;
    let mut skip = None;
    for range in rd_scan::eval_string_literals(text) {
        let raw = &text[range.clone()];
        if last_source_url(raw).is_none_or(library_url) {
            continue;
        }
        let Ok(module) = serde_json::from_str::<String>(raw) else {
            continue;
        };
        modules += 1;
        let Some(idx) = reserve(inner) else {
            continue;
        };
        match eval_module(inner, cfg, path, &module, idx) {
            Ok(done) => {
                let Ok(encoded) = serde_json::to_string(&with_comment(done.text, done.map)) else {
                    continue;
                };
                fill(inner, idx, done.ids);
                edits.push((range, encoded));
            }
            Err(s) => {
                skip.get_or_insert(s);
            }
        }
    }
    if modules == 0 {
        return None;
    }
    if edits.is_empty() {
        return Some(Err(skip.unwrap_or(Skip::NotOurs)));
    }
    let mut out = String::with_capacity(text.len() + edits.len() * 64);
    let mut last = 0;
    for (range, encoded) in &edits {
        out.push_str(&text[last..range.start]);
        out.push_str(encoded);
        last = range.end;
    }
    out.push_str(&text[last..]);
    Some(Ok(Instr {
        ids: Vec::new(),
        text: insert_prelude(&out, &inner.prelude).0,
        map: None,
    }))
}

/// One `eval` module: through its inline map (`eval-source-map`, Next.js),
/// or by name against the file its last `sourceURL` names (plain `eval`).
fn eval_module(inner: &Inner, cfg: &ProxyConfig, path: &str, module: &str, idx: u32) -> Done {
    let comment = srcmap::find_comment(module);
    let map = comment
        .as_ref()
        .filter(|_| cfg.sourcemaps)
        .and_then(|c| srcmap::data_url(&c.url))
        .and_then(|bytes| SourceMap::parse(&bytes));
    let text = blank_comment(module, comment.as_ref());
    match map {
        Some(map) => with_map(inner, cfg, path, &text, &map, path, idx, None),
        None => {
            let orig = last_source_url(module).and_then(|u| resolve_source(cfg, path, u));
            let had_comment = comment.is_some() && cfg.sourcemaps;
            let served = format!("served in an eval module of {path}");
            without_map(inner, cfg, &served, &text, orig, had_comment, idx, None)
        }
    }
}

// ---- source maps ------------------------------------------------------------

/// `base` + `rel` as a URL path, with `.` and `..` resolved.
pub(crate) fn join_url_path(base: &str, rel: &str) -> String {
    let rel = rel.split(['?', '#']).next().unwrap_or_default();
    let mut segs: Vec<&str> = Vec::new();
    if !rel.starts_with('/') {
        let dir = &base[..base.rfind('/').map(|i| i + 1).unwrap_or(0)];
        segs.extend(dir.split('/').filter(|s| !s.is_empty()));
    }
    for s in rel.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            s => segs.push(s),
        }
    }
    format!("/{}", segs.join("/"))
}

/// A map's bytes: fetched, or still in a `data:` URL (decoded off the runtime).
enum MapBytes {
    Fetched(Vec<u8>),
    DataUrl(String),
}

/// The bytes of the map a script's comment names, and the URL path its
/// sources are relative to.
async fn map_bytes(
    inner: &Inner,
    up: &Upstream,
    js_path: &str,
    url: &str,
) -> Option<(MapBytes, String)> {
    if url.starts_with("data:") {
        return Some((MapBytes::DataUrl(url.to_string()), js_path.to_string()));
    }
    let map_path = if let Some(rest) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    {
        // An absolute URL: only follow it on this origin.
        let (auth, p) = rest.split_once('/').unwrap_or((rest, ""));
        if !auth.eq_ignore_ascii_case(&up.authority) && !up.loopback {
            return None;
        }
        join_url_path("/", p)
    } else {
        join_url_path(js_path, url)
    };
    let bytes = fetch(inner, up, &map_path).await?;
    Some((MapBytes::Fetched(bytes), map_path))
}

async fn fetch(inner: &Inner, up: &Upstream, path: &str) -> Option<Vec<u8>> {
    let uri = format!("http://{}{}", up.authority, path)
        .parse::<hyper::Uri>()
        .ok()?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    set_host(&mut headers, up);
    let make = || {
        let mut builder = hyper::Request::builder()
            .method(Method::GET)
            .uri(uri.clone());
        if let Some(h) = builder.headers_mut() {
            *h = headers.clone();
        }
        builder.body(Full::new(Bytes::new())).ok()
    };
    let resp = send(inner, "dev server", &Method::GET, path, make)
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let (parts, body) = resp.into_parts();
    let bytes = body.collect().await.ok()?.to_bytes();
    match decode(&parts.headers, &bytes) {
        Ok(Some(d)) => Some(d),
        Ok(None) => Some(bytes.to_vec()),
        Err(_) => None,
    }
}

fn windows_abs(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\')
}

/// A path inside `node_modules`: never the app's code.
fn in_node_modules(p: &str) -> bool {
    p.contains("/node_modules/") || p.starts_with("node_modules/")
}

/// Folders a project-relative source path may start from: `frontend.root`,
/// then each folder above it up to the frontend's source folder (a Next.js
/// app in a sub-folder; Turbopack's `[project]`).
fn project_dirs(cfg: &ProxyConfig) -> Vec<PathBuf> {
    let stop = path_key(&cfg.source_dir);
    let mut out = Vec::new();
    let mut dir = Some(cfg.root.as_path());
    while let Some(d) = dir {
        out.push(d.to_path_buf());
        let k = path_key(d);
        if k == stop || !k.starts_with(&stop) {
            break;
        }
        dir = d.parent();
    }
    if !out.iter().any(|d| path_key(d) == stop) {
        out.push(cfg.source_dir.clone());
    }
    out
}

/// A container path on this machine, through `frontend.docker.path_map`
/// (the longest matching container folder wins).
fn host_path(cfg: &ProxyConfig, p: &str) -> Option<PathBuf> {
    cfg.path_map
        .iter()
        .filter(|(container, _)| {
            let c = container.trim_end_matches('/');
            p == c || (p.starts_with(c) && p.as_bytes().get(c.len()) == Some(&b'/'))
        })
        .max_by_key(|(container, _)| container.trim_end_matches('/').len())
        .map(|(container, host)| {
            let rest = &p[container.trim_end_matches('/').len()..];
            host.join(rest.trim_start_matches('/'))
        })
}

/// The scanned file a URL path names: under the source folder, else the one
/// file whose path ends with it.
fn by_url_path<'a>(cfg: &'a ProxyConfig, base: &str, s: &str) -> Option<&'a Original> {
    let o = &cfg.originals;
    let p = srcmap::percent_decode(&join_url_path(base, s));
    o.by_path(&cfg.source_dir.join(p.trim_start_matches('/')))
        .or_else(|| o.by_suffix(&p))
}

/// The original file a map's source entry names, if it is under `frontend.root`.
fn resolve_source<'a>(cfg: &'a ProxyConfig, base: &str, source: &str) -> Option<&'a Original> {
    let o = &cfg.originals;
    match srcmap::classify_source(source) {
        SourceRef::Foreign => None,
        SourceRef::File(p) => {
            if in_node_modules(&p) {
                return None;
            }
            o.by_path(Path::new(&p))
                .or_else(|| host_path(cfg, &p).and_then(|h| o.by_path(&h)))
                .or_else(|| o.by_real_path(Path::new(&p)))
        }
        SourceRef::ProjectRelative(rest) => {
            if in_node_modules(&rest) {
                return None;
            }
            project_dirs(cfg)
                .iter()
                .find_map(|d| o.by_path(&d.join(&rest)))
                .or_else(|| o.by_suffix(&rest))
        }
        SourceRef::Absolute(p) => {
            if let Some(rest) = p.strip_prefix("/@fs") {
                // Vite's files outside its root.
                let q = rest
                    .strip_prefix('/')
                    .filter(|q| windows_abs(q))
                    .unwrap_or(rest);
                return o.by_path(Path::new(q));
            }
            if in_node_modules(&p) {
                return None;
            }
            o.by_path(Path::new(&p))
                .or_else(|| host_path(cfg, &p).and_then(|h| o.by_path(&h)))
                .or_else(|| o.by_real_path(Path::new(&p)))
                .or_else(|| by_url_path(cfg, base, &p))
        }
        SourceRef::Relative(s) => by_url_path(cfg, base, &s),
    }
}

/// The original file a served URL path is, for scripts without a usable map.
fn original_for_url<'a>(cfg: &'a ProxyConfig, path: &str) -> Option<&'a Original> {
    let o = &cfg.originals;
    if let Some(rest) = path.strip_prefix("/@fs") {
        let p = rest
            .strip_prefix('/')
            .filter(|q| windows_abs(q))
            .unwrap_or(rest);
        return o.by_path(Path::new(p));
    }
    let rel = srcmap::percent_decode(path.trim_start_matches('/'));
    o.by_path(&cfg.source_dir.join(&rel))
        .or_else(|| o.by_path(&cfg.root.join(&rel)))
        .or_else(|| o.by_suffix(&rel))
}

/// Pass a WebSocket (or other) upgrade through to the upstream: as it is,
/// except Next.js's HMR socket, whose module updates get counters.
async fn tunnel(inner: &Arc<Inner>, up: &Upstream, mut req: Request<Body>) -> Response {
    let client_upgrade = hyper::upgrade::on(&mut req);
    let (parts, _) = req.into_parts();
    let pq = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());
    let hmr = hmr::chunk_base(parts.uri.path());
    let stream = match tokio::net::TcpStream::connect(&up.authority).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(path = %pq, error = %e, "dev server unreachable for an upgrade");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    let _ = stream.set_nodelay(true);
    let (mut sender, conn) = match hyper::client::conn::http1::handshake::<_, Empty<Bytes>>(
        TokioIo::new(stream),
    )
    .await
    {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!(path = %pq, error = %error_chain(&e), "upgrade handshake failed");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    tokio::spawn(async move {
        let _ = conn.with_upgrades().await;
    });
    let mut headers = parts.headers;
    rewrite_dev_origin(&mut headers, parts.uri.path(), up);
    set_host(&mut headers, up);
    if hmr.is_some() {
        // No permessage-deflate, so the frames can be read and rewritten.
        headers.remove(header::SEC_WEBSOCKET_EXTENSIONS);
    }
    let mut builder = hyper::Request::builder().method(parts.method).uri(&pq);
    if let Some(h) = builder.headers_mut() {
        *h = headers;
    }
    let Ok(upstream_req) = builder.body(Empty::<Bytes>::new()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let resp = match sender.send_request(upstream_req).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(path = %pq, error = %error_chain(&e), "upgrade request failed");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    if resp.status() != StatusCode::SWITCHING_PROTOCOLS {
        let (p, body) = resp.into_parts();
        let bytes = body
            .collect()
            .await
            .map(|c| c.to_bytes())
            .unwrap_or_default();
        return Response::from_parts(p, Body::from(bytes));
    }
    let resp_headers = resp.headers().clone();
    let upstream_upgrade = hyper::upgrade::on(resp);
    let inner = inner.clone();
    tokio::spawn(async move {
        if let (Ok(c), Ok(u)) = (client_upgrade.await, upstream_upgrade.await) {
            let mut c = TokioIo::new(c);
            let mut u = TokioIo::new(u);
            match hmr {
                Some(base) => hmr::relay(inner, base, c, u).await,
                None => {
                    let _ = tokio::io::copy_bidirectional(&mut c, &mut u).await;
                }
            }
        }
    });
    let mut out = Response::new(Body::empty());
    *out.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    *out.headers_mut() = resp_headers;
    out
}

/// `p` with symbolic links resolved, when it exists; without the `\\?\`
/// prefix Windows puts on it.
pub(crate) fn real_path(p: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(p).ok()?;
    let s = real.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return Some(PathBuf::from(format!(r"\\{rest}")));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return Some(PathBuf::from(rest));
    }
    Some(real)
}

/// Normalised key for an absolute path: `/` separators, `.` and `..` resolved,
/// lower case on Windows.
pub(crate) fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let mut segs: Vec<&str> = Vec::new();
    let absolute = s.starts_with('/');
    for seg in s.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            seg => segs.push(seg),
        }
    }
    let joined = segs.join("/");
    let out = if absolute {
        format!("/{joined}")
    } else {
        joined
    };
    if cfg!(windows) {
        out.to_ascii_lowercase()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_parsing() {
        let u = parse_upstream("http://127.0.0.1:5173/").unwrap();
        assert_eq!(u.authority, "127.0.0.1:5173");
        assert!(u.loopback);
        let u = parse_upstream("http://localhost:3000").unwrap();
        assert!(u.loopback);
        let u = parse_upstream("http://web").unwrap();
        assert_eq!(u.authority, "web:80");
        assert!(!u.loopback);
        assert!(parse_upstream("https://127.0.0.1:5173").is_err());
        assert!(parse_upstream("127.0.0.1:5173").is_err());
    }

    #[test]
    fn url_paths_join() {
        assert_eq!(join_url_path("/src/App.tsx", "App.tsx"), "/src/App.tsx");
        assert_eq!(join_url_path("/src/a/b.js", "../c.ts?x=1"), "/src/c.ts");
        assert_eq!(join_url_path("/assets/x.js", "/src/y.ts"), "/src/y.ts");
        assert_eq!(join_url_path("/x.js", "../../y.ts"), "/y.ts");
    }

    #[test]
    fn upgrades_are_detected() {
        let mut h = HeaderMap::new();
        h.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        h.insert(
            header::CONNECTION,
            HeaderValue::from_static("keep-alive, Upgrade"),
        );
        assert!(is_upgrade(&h));
        h.remove(header::CONNECTION);
        assert!(!is_upgrade(&h));
    }

    #[test]
    fn decodes_gzip_and_br() {
        use std::io::Write as _;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(b"console.log(1)").unwrap();
        let gz = gz.finish().unwrap();
        let mut h = HeaderMap::new();
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        assert_eq!(decode(&h, &gz).unwrap().unwrap(), b"console.log(1)");
        // "hello" compressed with brotli (quality 11)
        let br: &[u8] = &[0x0b, 0x02, 0x80, 0x68, 0x65, 0x6c, 0x6c, 0x6f, 0x03];
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("br"));
        assert_eq!(decode(&h, br).unwrap().unwrap(), b"hello");
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("zstd"));
        assert!(decode(&h, b"x").is_err());
        h.remove(header::CONTENT_ENCODING);
        assert!(decode(&h, b"x").unwrap().is_none());
    }

    /// A config whose scanned files are `files` (paths from `/repo`), with
    /// `frontend.root` at `/repo/<root>`.
    fn resolver(root: &str, files: &[&str]) -> ProxyConfig {
        let repo = PathBuf::from("/repo");
        let originals = crate::Originals::new(
            files
                .iter()
                .map(|f| {
                    let text = "function f() {}\n".to_string();
                    let scanned = rd_scan::scan_source("web", f, Lang::JavaScript, &text).unwrap();
                    (repo.join(f), scanned, text)
                })
                .collect(),
        );
        ProxyConfig {
            source_dir: repo.clone(),
            root: repo.join(root),
            originals: std::sync::Arc::new(originals),
            path_map: vec![("/app".into(), repo.join("web"))],
            ..Default::default()
        }
    }

    fn resolved(cfg: &ProxyConfig, base: &str, source: &str) -> Option<String> {
        resolve_source(cfg, base, source).map(|o| o.file.path.clone())
    }

    #[test]
    fn map_sources_resolve_in_every_bundler_form() {
        let cfg = resolver(
            "web/app",
            &["web/app/Cart.tsx", "web/app/page.tsx", "lib/util.ts"],
        );
        let cart = Some("web/app/Cart.tsx".to_string());
        for source in [
            // Turbopack dev and webpack eval-source-map on POSIX.
            "file:///repo/web/app/Cart.tsx",
            "/repo/web/app/Cart.tsx",
            // Turbopack production: `[project]` is the folder Next ran in.
            "turbopack:///[project]/app/Cart.tsx",
            "turbopack:///[project]/web/app/Cart.tsx",
            // webpack, with the query its eval devtools add.
            "webpack://_N_E/./app/Cart.tsx?",
            "webpack://shop/./web/app/Cart.tsx?abcd",
            "webpack-internal:///(app-pages-browser)/./app/Cart.tsx",
            // A container path through frontend.docker.path_map.
            "file:///app/app/Cart.tsx",
            "/app/app/Cart.tsx",
            // Relative to the map's URL.
            "../../../app/Cart.tsx",
        ] {
            assert_eq!(
                resolved(&cfg, "/_next/static/chunks/x.js", source),
                cart,
                "{source}"
            );
        }
        for source in [
            "turbopack:///[turbopack]/browser/runtime.ts",
            "turbopack:///[next]/entry/app.tsx",
            "webpack://_N_E/?6d5b",
            "webpack://_N_E/./node_modules/react/index.js",
            "file:///repo/web/node_modules/x/Cart.tsx",
            "turbopack:///[project]/app/Missing.tsx",
        ] {
            assert_eq!(resolved(&cfg, "/x.js", source), None, "{source}");
        }
        // Outside frontend.root's folders, but one file ends with the path.
        assert_eq!(
            resolved(&cfg, "/x.js", "turbopack:///[project]/lib/util.ts"),
            Some("lib/util.ts".to_string())
        );
    }

    #[test]
    fn project_dirs_climb_from_the_root_to_the_source_folder() {
        let cfg = resolver("web/app", &[]);
        let dirs: Vec<String> = project_dirs(&cfg)
            .iter()
            .map(|d| d.to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(dirs, vec!["/repo/web/app", "/repo/web", "/repo"]);
    }

    #[test]
    fn eval_module_urls_are_read_from_the_raw_text() {
        let chunk = r#"eval("a\n//# sourceURL=webpack://x/./src/a.ts?"); eval(__webpack_require__.ts("b\n//# sourceURL=webpack-internal:///(rsc)/./node_modules/b.js")); eval(code);"#;
        assert_eq!(
            raw_eval_modules(chunk),
            vec![
                Some("webpack://x/./src/a.ts?"),
                Some("webpack-internal:///(rsc)/./node_modules/b.js")
            ]
        );
        assert!(library_url("webpack-internal:///(rsc)/./node_modules/b.js"));
        assert!(!library_url("webpack://x/./src/a.ts?"));
    }

    #[test]
    fn path_keys_resolve_dots() {
        let k = path_key(Path::new("/a/b/../c/./d.ts"));
        assert_eq!(k, "/a/c/d.ts");
    }

    /// A folder link: a symbolic link, or a junction on Windows (which
    /// needs no privilege). False when the system refuses.
    fn link_dir(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .is_ok_and(|o| o.status.success())
        }
    }

    #[test]
    fn file_sources_resolve_through_a_linked_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let base = real_path(tmp.path()).unwrap();
        let real = base.join("real");
        std::fs::create_dir_all(real.join("app")).unwrap();
        let text = "export function f() { return 1; }\n";
        std::fs::write(real.join("app/Cart.tsx"), text).unwrap();
        let link = base.join("link");
        if !link_dir(&real, &link) {
            eprintln!("cannot make a folder link here; skipped");
            return;
        }
        let scanned = rd_scan::scan_source("web", "app/Cart.tsx", Lang::Tsx, text).unwrap();
        // The config reaches the project through the link and the dev server
        // names the real path (macOS `/tmp`), and the other way round.
        for (scanned_at, served_as) in [(&link, &real), (&real, &link)] {
            let originals = crate::Originals::new(vec![(
                scanned_at.join("app/Cart.tsx"),
                scanned.clone(),
                text.to_string(),
            )]);
            let cfg = ProxyConfig {
                source_dir: scanned_at.clone(),
                root: scanned_at.join("app"),
                originals: std::sync::Arc::new(originals),
                ..Default::default()
            };
            let file = served_as.join("app/Cart.tsx");
            let file = file.to_string_lossy().replace('\\', "/");
            for source in [
                format!("file:///{}", file.trim_start_matches('/')),
                file.clone(),
            ] {
                assert_eq!(
                    resolved(&cfg, "/x.js", &source),
                    Some("app/Cart.tsx".to_string()),
                    "{source}"
                );
            }
        }
    }
}
