// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Proxy mode: the gateway fronts a dev or preview server (Vite, Next.js,
//! webpack dev server). HTML gets the prelude, with room made for it in any
//! Content-Security-Policy; JavaScript gets counters on the generated blocks
//! that its source map ties to files under `frontend.root`, each registered as
//! an alias of the innermost original block; WebSocket upgrades (HMR) pass
//! straight through.

use std::collections::HashSet;
use std::io::Read as _;
use std::path::Path;

use axum::body::Body;
use axum::extract::Request;
use axum::http::uri::PathAndQuery;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Full};
use hyper_util::rt::TokioIo;
use rd_scan::Lang;

use crate::instrument::{inject_prelude, instrument_js_masked};
use crate::srcmap::{self, SourceMap};
use crate::{Inner, Original, ProxyConfig, csp};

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

/// Conditional request headers. They reach the dev server as sent, so
/// pass-through assets revalidate; see [`proxy`] for scripts and pages.
const CONDITIONAL: &[&str] = &[
    "if-none-match",
    "if-modified-since",
    "if-match",
    "if-unmodified-since",
    "if-range",
];

/// Content codings [`decode`] can undo.
const DECODABLE: &[&str] = &["gzip", "x-gzip", "deflate", "br", "identity"];

/// The browser's `Accept-Encoding` with only the codings the gateway can
/// decode, so a script or page it has to rewrite never arrives as, say, zstd,
/// while everything else keeps its compression. `None` leaves the header out.
fn decodable_accept_encoding(headers: &HeaderMap) -> Option<HeaderValue> {
    let v = headers.get(header::ACCEPT_ENCODING)?.to_str().ok()?;
    let kept: Vec<&str> = v
        .split(',')
        .map(str::trim)
        .filter(|t| {
            let name = t.split(';').next().unwrap_or_default().trim();
            DECODABLE.iter().any(|d| name.eq_ignore_ascii_case(d))
        })
        .collect();
    let kept = if kept.is_empty() {
        "identity".to_string()
    } else {
        kept.join(", ")
    };
    HeaderValue::from_str(&kept).ok()
}

/// Could this request get an HTML page or a script of ours back? Decides
/// whether a `304` to a conditional request is retried unconditionally: the
/// browser may hold a copy from before the gateway rewrote (or could rewrite)
/// it. Other files revalidate normally.
fn may_be_rewritten(method: &Method, headers: &HeaderMap, path: &str) -> bool {
    if method != Method::GET || library_path(path) {
        return false;
    }
    let dest = headers
        .get("sec-fetch-dest")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if matches!(
        dest,
        "script" | "document" | "iframe" | "frame" | "worker" | "sharedworker" | "serviceworker"
    ) {
        return true;
    }
    let file = path.rsplit('/').next().unwrap_or_default();
    match file.rsplit_once('.') {
        None => true,
        Some((_, ext)) => matches!(
            ext.to_ascii_lowercase().as_str(),
            "js" | "mjs"
                | "cjs"
                | "jsx"
                | "ts"
                | "tsx"
                | "mts"
                | "cts"
                | "vue"
                | "svelte"
                | "astro"
                | "html"
                | "htm"
        ),
    }
}

/// A body that replays bytes already read, then the rest of the stream:
/// for a response too large to rewrite, after part of it was buffered.
struct Prefixed {
    prefix: Option<Bytes>,
    rest: hyper::body::Incoming,
}

impl hyper::body::Body for Prefixed {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, hyper::Error>>> {
        if let Some(p) = self.prefix.take() {
            return std::task::Poll::Ready(Some(Ok(hyper::body::Frame::data(p))));
        }
        std::pin::Pin::new(&mut self.rest).poll_frame(cx)
    }
}

/// A response body read up to [`MAX_BODY`].
enum Buffered {
    Whole(Bytes),
    /// Larger than the limit: what was read, and the rest still to come.
    TooLarge(Prefixed),
}

async fn buffer(mut body: hyper::body::Incoming) -> Result<Buffered, hyper::Error> {
    let mut buf = bytes::BytesMut::new();
    while let Some(frame) = body.frame().await {
        if let Ok(data) = frame?.into_data() {
            buf.extend_from_slice(&data);
            if buf.len() > MAX_BODY {
                return Ok(Buffered::TooLarge(Prefixed {
                    prefix: Some(buf.freeze()),
                    rest: body,
                }));
            }
        }
    }
    Ok(Buffered::Whole(buf.freeze()))
}

async fn send(
    inner: &Inner,
    up: &Upstream,
    method: &Method,
    pq: &str,
    headers: &HeaderMap,
    body: &Bytes,
) -> Result<hyper::Response<hyper::body::Incoming>, Response> {
    let Ok(uri) = format!("http://{}{}", up.authority, pq).parse::<hyper::Uri>() else {
        return Err(StatusCode::BAD_REQUEST.into_response());
    };
    let mut builder = hyper::Request::builder()
        .method(method.clone())
        .uri(uri)
        .version(hyper::Version::HTTP_11);
    if let Some(h) = builder.headers_mut() {
        *h = headers.clone();
    }
    let Ok(req) = builder.body(Full::new(body.clone())) else {
        return Err(StatusCode::BAD_REQUEST.into_response());
    };
    inner.client.request(req).await.map_err(|e| {
        tracing::warn!(error = %e, "dev server unreachable");
        (
            StatusCode::BAD_GATEWAY,
            "RelicDig gateway: the frontend dev server is unreachable",
        )
            .into_response()
    })
}

/// Forward one request to the dev server.
///
/// The response is classified before its body is read. Only a successful
/// non-`HEAD` request for HTML or JavaScript is buffered (up to [`MAX_BODY`]) and possibly
/// rewritten; everything else streams back as the dev server sent it, with
/// its length, encoding and validators: event streams, assets, `HEAD`,
/// `304` and range responses alike.
pub(crate) async fn proxy(inner: &Inner, cfg: &ProxyConfig, req: Request<Body>) -> Response {
    let Some(up) = inner.upstream.clone() else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    if is_upgrade(req.headers()) {
        return tunnel(&up, req).await;
    }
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
    match decodable_accept_encoding(&headers) {
        Some(v) => {
            headers.insert(header::ACCEPT_ENCODING, v);
        }
        None => {
            headers.remove(header::ACCEPT_ENCODING);
        }
    }
    set_host(&mut headers, &up);
    let mut resp = match send(inner, &up, &parts.method, &pq, &headers, &body).await {
        Ok(r) => r,
        Err(r) => return r,
    };
    // The browser's copy of a page or script may be one the gateway did not
    // rewrite (it was not ours then, or its map was missing): ask again
    // without validators so the current version is the one judged.
    let conditional = CONDITIONAL.iter().any(|h| headers.contains_key(*h));
    if resp.status() == StatusCode::NOT_MODIFIED
        && conditional
        && may_be_rewritten(&parts.method, &parts.headers, &path)
    {
        for h in CONDITIONAL {
            headers.remove(*h);
        }
        resp = match send(inner, &up, &parts.method, &pq, &headers, &body).await {
            Ok(r) => r,
            Err(r) => return r,
        };
    }
    let (mut rparts, rbody) = resp.into_parts();
    strip_hop_by_hop(&mut rparts.headers);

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
    if rparts.status != StatusCode::OK || parts.method == Method::HEAD || !(is_html || is_js) {
        return Response::from_parts(rparts, Body::new(rbody));
    }
    let bytes = match buffer(rbody).await {
        Ok(Buffered::Whole(b)) => b,
        Ok(Buffered::TooLarge(rest)) => {
            inner.warn(
                "not_instrumented",
                &path,
                &format!("{path}: larger than 64 MiB, served unchanged"),
            );
            return Response::from_parts(rparts, Body::new(rest));
        }
        Err(e) => {
            tracing::warn!(error = %e, "dev server response failed");
            return (StatusCode::BAD_GATEWAY, "dev server response failed").into_response();
        }
    };
    let decoded = match decode(&rparts.headers, &bytes) {
        Ok(Some(d)) => Bytes::from(d),
        Ok(None) => bytes.clone(),
        Err(e) => {
            inner.warn("not_instrumented", &path, &format!("{path}: {e}"));
            return Response::from_parts(rparts, Body::from(bytes));
        }
    };
    let new_body = if is_html {
        html(inner, &mut rparts.headers, &decoded)
    } else {
        js(inner, cfg, &up, &path, &decoded).await
    };
    match new_body {
        Some(b) => {
            for h in [
                header::CONTENT_ENCODING,
                header::CONTENT_LENGTH,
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
        // Served as received: its own length, encoding and validators hold.
        None => Response::from_parts(rparts, Body::from(bytes)),
    }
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

/// The page with the prelude, and room for it in any CSP. `None` leaves the
/// page as it is (UTF-16, which the byte-level scan cannot read).
fn html(inner: &Inner, headers: &mut HeaderMap, body: &[u8]) -> Option<Bytes> {
    if body.starts_with(&[0xFF, 0xFE]) || body.starts_with(&[0xFE, 0xFF]) {
        inner.warn(
            "not_instrumented",
            "",
            "a page is UTF-16 encoded; the prelude was not added to it",
        );
        return None;
    }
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
    const NEEDLE: &[u8] = b"content-security-policy";
    let has_meta_csp = body
        .windows(NEEDLE.len())
        .any(|w| w.eq_ignore_ascii_case(NEEDLE));
    let page = if has_meta_csp {
        std::borrow::Cow::Owned(csp::rewrite_meta(body, &inner.prelude_hash))
    } else {
        std::borrow::Cow::Borrowed(body)
    };
    Some(Bytes::from(inject_prelude(&page, &inner.prelude)))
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

/// Where a script's source map comes from, as read for this request.
enum MapSource {
    /// No map comment, maps off, or a map on another origin.
    None,
    /// A `data:` URL in the script itself.
    Inline(String),
    /// A map file on the dev server: its request target and current bytes
    /// (`None` when it could not be fetched).
    External {
        target: PathAndQuery,
        bytes: Option<Vec<u8>>,
    },
}

impl MapSource {
    async fn read(inner: &Inner, up: &Upstream, js_path: &str, url: &str) -> MapSource {
        if url.starts_with("data:") {
            return MapSource::Inline(url.to_string());
        }
        let Some(target) = external_map_target(up, js_path, url) else {
            return MapSource::None;
        };
        let bytes = fetch(inner, up, target.as_str()).await;
        MapSource::External { target, bytes }
    }

    /// The parsed map and the URL path its sources are relative to.
    fn parse(&self, js_path: &str) -> Option<(SourceMap, String)> {
        match self {
            MapSource::None => None,
            MapSource::Inline(url) => {
                SourceMap::parse(&srcmap::data_url(url)?).map(|m| (m, js_path.to_string()))
            }
            MapSource::External { target, bytes } => {
                SourceMap::parse(bytes.as_deref()?).map(|m| (m, target.path().to_string()))
            }
        }
    }
}

/// The cache key of one version of a script. An external map is part of it:
/// the script can stay byte for byte the same while its map changes, or
/// becomes readable after a failed fetch, and either changes the counters.
fn script_key(path: &str, data: &[u8], map: &MapSource) -> String {
    let mut input = Vec::with_capacity(path.len() + data.len() + 80);
    input.extend_from_slice(path.as_bytes());
    input.push(0);
    input.extend_from_slice(data);
    if let MapSource::External { target, bytes } = map {
        input.push(0);
        input.extend_from_slice(target.as_str().as_bytes());
        input.push(0);
        match bytes {
            Some(b) => input.extend_from_slice(rd_model::sha256_hex(b).as_bytes()),
            None => input.push(b'-'),
        }
    }
    rd_model::sha256_hex(&input)
}

async fn js(
    inner: &Inner,
    cfg: &ProxyConfig,
    up: &Upstream,
    path: &str,
    data: &[u8],
) -> Option<Bytes> {
    if library_path(path) {
        return None;
    }
    let text = std::str::from_utf8(data).ok()?;
    let comment = srcmap::find_comment(text);
    let map = match (&comment, cfg.sourcemaps) {
        (Some(c), true) => MapSource::read(inner, up, path, &c.url).await,
        _ => MapSource::None,
    };
    let key = script_key(path, data, &map);
    if let Ok(reg) = inner.registry.read() {
        if let Some((_, body)) = reg.cache.get(&key) {
            return Some(body.clone());
        }
        if reg.passthrough.contains(&key) {
            return None;
        }
    }
    // Reserve this file's index; an unused slot is harmless.
    let idx = {
        let mut reg = inner.registry.write().ok()?;
        reg.files.push(Vec::new());
        (reg.files.len() - 1) as u32
    };
    let result = instrument(inner, cfg, path, text, comment.as_ref(), &map, idx);
    let mut reg = inner.registry.write().ok()?;
    match result {
        Some((ids, text)) => {
            if let Some(slot) = reg.files.get_mut(idx as usize) {
                *slot = ids;
            }
            let body = Bytes::from(text);
            reg.cache.insert(key, (idx, body.clone()));
            Some(body)
        }
        None => {
            reg.passthrough.insert(key);
            None
        }
    }
}

/// Instrumented text and the block ID each generated block counts for;
/// `None` when nothing in the file is ours.
fn instrument(
    inner: &Inner,
    cfg: &ProxyConfig,
    path: &str,
    text: &str,
    comment: Option<&srcmap::MapComment>,
    map: &MapSource,
    idx: u32,
) -> Option<(Vec<Option<String>>, String)> {
    let map = map.parse(path);
    // Blank the old map comment out (same length, so every offset holds).
    let text: String = match comment {
        Some(c) => {
            let mut t = String::with_capacity(text.len());
            t.push_str(&text[..c.start]);
            t.extend(std::iter::repeat_n(' ', c.end - c.start));
            t.push_str(&text[c.end..]);
            t
        }
        None => text.to_string(),
    };
    match map {
        Some((map, base)) => with_map(inner, cfg, path, &text, &map, &base, idx),
        None => without_map(
            inner,
            cfg,
            path,
            &text,
            comment.is_some() && cfg.sourcemaps,
            idx,
        ),
    }
}

/// How a generated position is looked up in a source map.
#[derive(Clone, Copy)]
enum Lookup {
    /// The nearest mapping at or before it, moved by the distance to it;
    /// none when that mapping is unmapped code.
    Shifted,
    /// The nearest mapping at or before it; none when that is unmapped code.
    Exact,
    /// The nearest *mapped* segment, skipping unmapped code (for a block's
    /// first statement, where transforms insert helpers like `_s()`).
    SkipUnmapped,
}

fn with_map(
    inner: &Inner,
    cfg: &ProxyConfig,
    path: &str,
    text: &str,
    map: &SourceMap,
    base: &str,
    idx: u32,
) -> Option<(Vec<Option<String>>, String)> {
    let norm = |s: &str| s.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let ours: Vec<Option<&Original>> = (0..map.sources.len())
        .map(|i| {
            let o = resolve_source(cfg, base, &map.source_path(i)?)?;
            if let Some(Some(content)) = map.sources_content.get(i) {
                if norm(content) != norm(&o.text) {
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
            Some(o)
        })
        .collect();
    if ours.iter().all(Option::is_none) {
        return None;
    }
    let generated = match rd_scan::scan_source(&cfg.source, path, Lang::JavaScript, text) {
        Ok(g) => g,
        Err(e) => {
            inner.warn("not_instrumented", path, &format!("{path}: {e}"));
            return None;
        }
    };
    let starts = srcmap::line_starts(text);
    // Where a generated position came from, as (original file, byte).
    let original_at = |pos: usize, how: Lookup| -> Option<(&Original, usize)> {
        let (line, col) = srcmap::position(text, &starts, pos);
        let (src, oline, ocol) = match how {
            Lookup::Shifted => map.lookup_shifted(line, col)?,
            Lookup::Exact => map.lookup_exact(line, col)?,
            Lookup::SkipUnmapped => map.lookup(line, col)?,
        };
        let orig = (*ours.get(src as usize)?)?;
        Some((
            orig,
            srcmap::byte_at(&orig.text, &orig.starts, oline, ocol)?,
        ))
    };
    let ids: Vec<Option<String>> = generated
        .blocks
        .iter()
        .map(|b| {
            // 1. The block's own start lands on the start of an original block
            //    of the same kind: that block.
            if let Some((orig, byte)) = original_at(b.start_byte, Lookup::Shifted) {
                if let Some(o) = orig
                    .file
                    .blocks
                    .iter()
                    .rev()
                    .find(|o| o.start_byte == byte && o.kind == b.kind)
                {
                    return Some(o.id.clone());
                }
            }
            // 2. Else the innermost original block around its first statement
            //    (transforms may insert unmapped code there, e.g. React
            //    Refresh's `_s()`, so this lookup alone skips back past
            //    unmapped segments), then around its start, where unmapped
            //    code (a bundler-injected helper) maps nowhere.
            original_at(b.probe, Lookup::SkipUnmapped)
                .or_else(|| original_at(b.start_byte, Lookup::Exact))
                .and_then(|(orig, byte)| orig.innermost(byte).map(str::to_string))
        })
        .collect();
    if ids.iter().all(Option::is_none) {
        return None;
    }
    let mask: Vec<bool> = ids.iter().map(Option::is_some).collect();
    let inst = instrument_js_masked(text, &generated, idx, &inner.prelude, Some(&mask));
    let mut out = inst.text.clone();
    if cfg.keep_devtools_maps {
        // Move every mapping by the text inserted before it.
        let new_starts = srcmap::line_starts(&out);
        let shift = |line: u32, col: u32| -> (u32, u32) {
            match srcmap::byte_at(text, &starts, line, col) {
                Some(b) => srcmap::position(&out, &new_starts, inst.shift(b)),
                None => (line, col),
            }
        };
        let rewritten = map.rewritten(shift);
        if let Ok(json) = serde_json::to_vec(&rewritten) {
            out.push_str("\n//# sourceMappingURL=data:application/json;base64,");
            out.push_str(&srcmap::base64_encode(&json));
            out.push('\n');
        }
    }
    Some((ids, out))
}

fn without_map(
    inner: &Inner,
    cfg: &ProxyConfig,
    path: &str,
    text: &str,
    had_comment: bool,
    idx: u32,
) -> Option<(Vec<Option<String>>, String)> {
    let orig = original_for_url(cfg, path)?;
    let generated =
        rd_scan::scan_source(&cfg.source, &orig.file.path, Lang::JavaScript, text).ok()?;
    let known: HashSet<&str> = orig.file.blocks.iter().map(|b| b.id.as_str()).collect();
    let ids: Vec<Option<String>> = generated
        .blocks
        .iter()
        .map(|b| known.contains(b.id.as_str()).then(|| b.id.clone()))
        .collect();
    if ids.iter().all(Option::is_none) {
        return None;
    }
    if text.trim_end() != orig.text.trim_end() {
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
                "{}: served as {path}, which differs from the file on disk and {why}; blocks were matched by name, so lines may be off",
                orig.file.path
            ),
        );
    }
    let mask: Vec<bool> = ids.iter().map(Option::is_some).collect();
    let inst = instrument_js_masked(text, &generated, idx, &inner.prelude, Some(&mask));
    Some((ids, inst.text))
}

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

/// Resolve only the path. The query selects the map version and must reach
/// the upstream unchanged, while a fragment is never part of an HTTP request.
fn external_map_target(up: &Upstream, js_path: &str, url: &str) -> Option<PathAndQuery> {
    let url = url.split('#').next()?;
    let (path, query) = url.split_at(url.find('?').unwrap_or(url.len()));
    let mut target = if let Some(rest) = path
        .strip_prefix("http://")
        .or_else(|| path.strip_prefix("https://"))
    {
        let (auth, p) = rest.split_once('/').unwrap_or((rest, ""));
        if !auth.eq_ignore_ascii_case(&up.authority) && !up.loopback {
            return None;
        }
        join_url_path("/", p)
    } else if path.is_empty() {
        js_path.to_string()
    } else {
        join_url_path(js_path, path)
    };
    target.push_str(query);
    target.parse().ok()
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
    let mut builder = hyper::Request::builder().method(Method::GET).uri(uri);
    if let Some(h) = builder.headers_mut() {
        *h = headers;
    }
    let resp = inner
        .client
        .request(builder.body(Full::new(Bytes::new())).ok()?)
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

fn percent_decode(s: &str) -> String {
    String::from_utf8_lossy(&srcmap::data_url(&format!("data:,{s}")).unwrap_or_default())
        .into_owned()
}

fn windows_abs(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\')
}

/// The original file a map's source entry names, if it is under `frontend.root`.
fn resolve_source<'a>(cfg: &'a ProxyConfig, base: &str, source: &str) -> Option<&'a Original> {
    let o = &cfg.originals;
    let s = source.replace('\\', "/");
    if let Some(rest) = s.strip_prefix("file://") {
        let p = percent_decode(rest);
        let p = p.strip_prefix('/').filter(|q| windows_abs(q)).unwrap_or(&p);
        return o.by_path(Path::new(p));
    }
    if let Some(rest) = s.strip_prefix("webpack://") {
        let rest = rest.split_once('/').map(|(_, r)| r).unwrap_or(rest);
        let rest = rest.trim_start_matches("./");
        return o
            .by_path(&cfg.source_dir.join(rest))
            .or_else(|| o.by_suffix(rest));
    }
    if windows_abs(&s) {
        return o.by_path(Path::new(&s));
    }
    if let Some(rest) = s.strip_prefix("/@fs") {
        let p = rest
            .strip_prefix('/')
            .filter(|q| windows_abs(q))
            .unwrap_or(rest);
        return o.by_path(Path::new(p));
    }
    if s.starts_with('/') {
        if let Some(f) = o.by_path(Path::new(&s)) {
            return Some(f);
        }
    }
    let url_path = join_url_path(base, &s);
    o.by_path(&cfg.source_dir.join(url_path.trim_start_matches('/')))
        .or_else(|| o.by_suffix(&url_path))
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
    let rel = percent_decode(path.trim_start_matches('/'));
    o.by_path(&cfg.source_dir.join(&rel))
        .or_else(|| o.by_path(&cfg.root.join(&rel)))
        .or_else(|| o.by_suffix(&rel))
}

/// Pass a WebSocket (or other) upgrade straight through to the upstream.
async fn tunnel(up: &Upstream, mut req: Request<Body>) -> Response {
    let client_upgrade = hyper::upgrade::on(&mut req);
    let (parts, _) = req.into_parts();
    let pq = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());
    let stream = match tokio::net::TcpStream::connect(&up.authority).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "dev server unreachable for an upgrade");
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
            tracing::warn!(error = %e, "upgrade handshake failed");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    tokio::spawn(async move {
        let _ = conn.with_upgrades().await;
    });
    let mut headers = parts.headers;
    set_host(&mut headers, up);
    let mut builder = hyper::Request::builder().method(parts.method).uri(pq);
    if let Some(h) = builder.headers_mut() {
        *h = headers;
    }
    let Ok(upstream_req) = builder.body(Empty::<Bytes>::new()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let resp = match sender.send_request(upstream_req).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "upgrade request failed");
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
    tokio::spawn(async move {
        if let (Ok(c), Ok(u)) = (client_upgrade.await, upstream_upgrade.await) {
            let mut c = TokioIo::new(c);
            let mut u = TokioIo::new(u);
            let _ = tokio::io::copy_bidirectional(&mut c, &mut u).await;
        }
    });
    let mut out = Response::new(Body::empty());
    *out.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    *out.headers_mut() = resp_headers;
    out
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
    fn external_map_queries_are_not_path_segments() {
        let up = parse_upstream("http://web:5173").unwrap();
        let resolve = |url: &str| external_map_target(&up, "/src/app.js", url);
        for url in [
            "../maps/app.map",
            "/maps/app.map",
            "http://web:5173/maps/app.map",
        ] {
            let target = resolve(&format!("{url}?v=1&v=2&dir=a/../b%23#fragment")).unwrap();
            assert_eq!(target.path(), "/maps/app.map");
            assert_eq!(target.query(), Some("v=1&v=2&dir=a/../b%23"));
        }
        assert_eq!(resolve("?map=1").unwrap().as_str(), "/src/app.js?map=1");
        assert!(resolve("http://other:5173/app.map?v=1").is_none());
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

    #[test]
    fn path_keys_resolve_dots() {
        let k = path_key(Path::new("/a/b/../c/./d.ts"));
        assert_eq!(k, "/a/c/d.ts");
    }
}
