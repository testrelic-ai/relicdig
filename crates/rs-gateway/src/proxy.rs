// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! Forwarding backend routes, with a per-test `traceparent`.

use std::sync::atomic::Ordering;
use std::time::Instant;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client as HyperClient;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use rs_model::RequestRecord;

use crate::{BackendRoute, Inner, new_span_id, new_trace_id};

pub type Client = HyperClient<HttpConnector, Full<Bytes>>;

pub fn client() -> Client {
    let mut connector = HttpConnector::new();
    connector.set_nodelay(true);
    HyperClient::builder(TokioExecutor::new()).build(connector)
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

/// Counts the request as in flight, and lists it so a window that closes
/// before it finishes can still report it (status 0).
struct InflightGuard<'a> {
    inner: &'a Inner,
    id: u64,
    test_id: String,
    done: std::cell::Cell<bool>,
}

impl InflightGuard<'_> {
    fn finish(&self, rec: RequestRecord) {
        self.done.set(true);
        self.inner.record(&self.test_id, rec);
    }
}

impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        let pending = self
            .inner
            .pending
            .lock()
            .ok()
            .and_then(|mut p| p.remove(&self.id));
        // Cancelled before a response (the browser went away, or the test ended):
        // still report it, with status 0.
        if let (false, Some(p)) = (self.done.get(), pending) {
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

pub async fn forward(inner: &Inner, backend: &BackendRoute, req: Request<Body>) -> Response {
    let started = Instant::now();
    let (test_id, trace_id) = inner
        .window_ids()
        .unwrap_or_else(|| (String::new(), new_trace_id()));
    let traceparent = format!("00-{trace_id}-{}-01", new_span_id());

    let (parts, body) = req.into_parts();
    let method = parts.method.clone();
    let path = parts.uri.path().to_string();
    let path_and_query = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());

    inner.inflight.fetch_add(1, Ordering::SeqCst);
    let id = inner.next_request.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut p) = inner.pending.lock() {
        p.insert(
            id,
            crate::Pending {
                test_id: test_id.clone(),
                started,
                method: method.to_string(),
                path: path.clone(),
                backend: backend.name.clone(),
                traceparent: traceparent.clone(),
            },
        );
    }
    let guard = InflightGuard {
        inner,
        id,
        test_id: test_id.clone(),
        done: std::cell::Cell::new(false),
    };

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
                "request body too large for the RelicStratum gateway",
            )
                .into_response();
        }
    };

    let uri: Uri = match format!("http://{}{}", backend.upstream, path_and_query).parse() {
        Ok(u) => u,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let mut out = hyper::Request::builder()
        .method(parts.method)
        .uri(uri)
        .version(hyper::Version::HTTP_11);
    let mut headers = parts.headers;
    strip_hop_by_hop(&mut headers);
    headers.remove(header::HOST);
    if let Ok(v) = HeaderValue::from_str(&backend.upstream.to_string()) {
        headers.insert(header::HOST, v);
    }
    if let Ok(v) = HeaderValue::from_str(&traceparent) {
        headers.insert(HeaderName::from_static("traceparent"), v);
    }
    if !test_id.is_empty() {
        if let Ok(v) = HeaderValue::from_str(&test_id) {
            headers.insert(HeaderName::from_static("x-relicstratum-test"), v);
        }
    }
    if let Some(h) = out.headers_mut() {
        *h = headers;
    }
    let upstream_req = match out.body(Full::new(body_bytes)) {
        Ok(r) => r,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };

    match inner.client.request(upstream_req).await {
        Ok(resp) => {
            let (mut parts, body) = resp.into_parts();
            let bytes = match body.collect().await {
                Ok(c) => c.to_bytes(),
                Err(e) => {
                    tracing::warn!(error = %e, backend = %backend.name, "backend response body failed");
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
        Err(e) => {
            tracing::warn!(error = %e, backend = %backend.name, "backend unreachable");
            guard.finish(record(502));
            (
                StatusCode::BAD_GATEWAY,
                format!(
                    "RelicStratum gateway: backend `{}` is unreachable",
                    backend.name
                ),
            )
                .into_response()
        }
    }
}
