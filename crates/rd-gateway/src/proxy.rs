// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Forwarding backend routes, with a per-test `traceparent`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::client::legacy::Client as HyperClient;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioTimer};
use rd_model::RequestRecord;

use crate::{BackendRoute, Inner, Pending, new_span_id, new_trace_id};

pub type Client = HyperClient<HttpConnector, Full<Bytes>>;

/// Idle keep-alive connections are closed after this. Node's servers (Next.js,
/// Vite, Express) close theirs after 5 s, plus a 1 s buffer on Node 24; a
/// request sent on a socket they are closing fails, so ours go first.
const POOL_IDLE: Duration = Duration::from_secs(4);

pub fn client() -> Client {
    let mut connector = HttpConnector::new();
    connector.set_nodelay(true);
    HyperClient::builder(TokioExecutor::new())
        .pool_idle_timeout(POOL_IDLE)
        .pool_timer(TokioTimer::new())
        .build(connector)
}

/// An error and its causes, `a: b: c` (hyper's own message is only
/// "client error (SendRequest)").
pub(crate) fn error_chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        s.push_str(": ");
        s.push_str(&c.to_string());
        cause = c.source();
    }
    s
}

/// Methods that are safe to send twice.
fn retryable(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// Send the request `make` builds. On a connection error, a GET, HEAD or
/// OPTIONS request is sent once more (a pooled socket the server was closing,
/// for example). Every failure is logged with the method, path and causes.
pub(crate) async fn send(
    inner: &Inner,
    to: &str,
    method: &Method,
    pq: &str,
    make: impl Fn() -> Option<hyper::Request<Full<Bytes>>>,
) -> Result<hyper::Response<Incoming>, String> {
    let first = make().ok_or("cannot build the request")?;
    let why = match inner.client.request(first).await {
        Ok(r) => return Ok(r),
        Err(e) => error_chain(&e),
    };
    if !retryable(method) {
        tracing::warn!(%method, path = %pq, error = %why, "{to} request failed");
        return Err(why);
    }
    tracing::info!(%method, path = %pq, error = %why, "{to} request failed; retrying once");
    inner.count(|s| s.retries += 1);
    let again = make().ok_or("cannot build the request")?;
    inner.client.request(again).await.map_err(|e| {
        let why = error_chain(&e);
        tracing::warn!(%method, path = %pq, error = %why, "{to} request failed after a retry");
        why
    })
}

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

/// Max request or response body the gateway buffers (64 MiB).
const MAX_BODY: usize = 64 << 20;

/// Counts a request as in flight for the settle window. A recorded request is
/// also listed, so a window that closes before it finishes can still report
/// it (status 0).
pub(crate) struct InflightGuard<'a> {
    inner: &'a Inner,
    id: Option<u64>,
    test_id: String,
    done: AtomicBool,
}

impl<'a> InflightGuard<'a> {
    /// In flight from now; recorded in the test's `requests` when `record`
    /// is given.
    pub(crate) fn begin(inner: &'a Inner, record: Option<Pending>) -> InflightGuard<'a> {
        inner.inflight.fetch_add(1, Ordering::SeqCst);
        let test_id = record
            .as_ref()
            .map(|p| p.test_id.clone())
            .unwrap_or_default();
        let id = record.map(|p| {
            let id = inner.next_request.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut pending) = inner.pending.lock() {
                pending.insert(id, p);
            }
            id
        });
        InflightGuard {
            inner,
            id,
            test_id,
            done: AtomicBool::new(false),
        }
    }

    pub(crate) fn finish(&self, rec: RequestRecord) {
        if self.id.is_some() {
            self.done.store(true, Ordering::SeqCst);
            self.inner.record(&self.test_id, rec);
        }
    }
}

impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        let pending = self.id.and_then(|id| {
            self.inner
                .pending
                .lock()
                .ok()
                .and_then(|mut p| p.remove(&id))
        });
        // Cancelled before a response (the browser went away, or the test ended):
        // still report it, with status 0.
        if let (false, Some(p)) = (self.done.load(Ordering::SeqCst), pending) {
            self.inner.record(
                &self.test_id,
                RequestRecord {
                    method: p.method,
                    path: p.path,
                    status: 0,
                    ms: p.started.elapsed().as_millis() as u64,
                    backend: p.backend,
                    traceparent: p.traceparent,
                },
            );
        }
        self.inner.inflight.fetch_sub(1, Ordering::SeqCst);
        self.inner.touch();
    }
}

/// The open window's test ID and a fresh `traceparent` for one request.
pub(crate) fn trace_context(inner: &Inner) -> (String, String) {
    let (test_id, trace_id) = inner
        .window_ids()
        .unwrap_or_else(|| (String::new(), new_trace_id()));
    (test_id, format!("00-{trace_id}-{}-01", new_span_id()))
}

/// Add `traceparent` and `x-relicdig-test` to a request for a backend.
pub(crate) fn add_trace_headers(headers: &mut HeaderMap, traceparent: &str, test_id: &str) {
    if let Ok(v) = HeaderValue::from_str(traceparent) {
        headers.insert(HeaderName::from_static("traceparent"), v);
    }
    if !test_id.is_empty() {
        if let Ok(v) = HeaderValue::from_str(test_id) {
            headers.insert(HeaderName::from_static("x-relicdig-test"), v);
        }
    }
}

pub async fn forward(inner: &Inner, backend: &BackendRoute, req: Request<Body>) -> Response {
    let started = Instant::now();
    let (test_id, traceparent) = trace_context(inner);

    let (parts, body) = req.into_parts();
    let method = parts.method.clone();
    let path = parts.uri.path().to_string();
    let path_and_query = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());

    let guard = InflightGuard::begin(
        inner,
        Some(Pending {
            test_id: test_id.clone(),
            started,
            method: method.to_string(),
            path: path.clone(),
            backend: backend.name.clone(),
            traceparent: traceparent.clone(),
        }),
    );

    let record = |status: u16| RequestRecord {
        method: method.to_string(),
        path: path.clone(),
        status,
        ms: started.elapsed().as_millis() as u64,
        backend: backend.name.clone(),
        traceparent: traceparent.clone(),
    };

    let body_bytes = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(b) => b,
        Err(_) => {
            guard.finish(record(413));
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                "request body too large for the RelicDig gateway",
            )
                .into_response();
        }
    };

    let uri: Uri = match format!("http://{}{}", backend.upstream, path_and_query).parse() {
        Ok(u) => u,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let mut headers = parts.headers;
    strip_hop_by_hop(&mut headers);
    headers.remove(header::HOST);
    if let Ok(v) = HeaderValue::from_str(&backend.upstream.to_string()) {
        headers.insert(header::HOST, v);
    }
    add_trace_headers(&mut headers, &traceparent, &test_id);
    let make = || {
        let mut out = hyper::Request::builder()
            .method(method.clone())
            .uri(uri.clone())
            .version(hyper::Version::HTTP_11);
        if let Some(h) = out.headers_mut() {
            *h = headers.clone();
        }
        out.body(Full::new(body_bytes.clone())).ok()
    };

    let to = format!("backend `{}`", backend.name);
    match send(inner, &to, &method, &path_and_query, make).await {
        Ok(resp) => {
            let (mut parts, body) = resp.into_parts();
            let bytes = match body.collect().await {
                Ok(c) => c.to_bytes(),
                Err(e) => {
                    tracing::warn!(error = %error_chain(&e), backend = %backend.name, path = %path_and_query, "backend response body failed");
                    guard.finish(record(502));
                    return (StatusCode::BAD_GATEWAY, "backend response failed").into_response();
                }
            };
            if bytes.len() > MAX_BODY {
                guard.finish(record(502));
                return (StatusCode::BAD_GATEWAY, "backend response too large").into_response();
            }
            guard.finish(record(parts.status.as_u16()));
            strip_hop_by_hop(&mut parts.headers);
            parts.headers.remove(header::CONTENT_LENGTH);
            Response::from_parts(parts, Body::from(bytes))
        }
        Err(_) => {
            guard.finish(record(502));
            (
                StatusCode::BAD_GATEWAY,
                format!(
                    "RelicDig gateway: backend `{}` is unreachable",
                    backend.name
                ),
            )
                .into_response()
        }
    }
}
