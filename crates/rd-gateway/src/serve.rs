// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Serve mode: static files, with JavaScript instrumented and HTML given the prelude.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;

use crate::Inner;
use crate::instrument::{inject_prelude, instrument_js};

fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs" | "cjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("wasm") => "application/wasm",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Map a URL path into `dir`, refusing anything that climbs out of it.
fn resolve(dir: &Path, url_path: &str) -> Option<PathBuf> {
    let decoded = percent_decode(url_path);
    let mut p = dir.to_path_buf();
    for c in Path::new(decoded.trim_start_matches('/')).components() {
        match c {
            Component::Normal(seg) => p.push(seg),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(p)
}

fn is_under(path: &Path, root: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        if cfg!(windows) {
            s.to_ascii_lowercase()
        } else {
            s
        }
    };
    let (p, r) = (norm(path), norm(root));
    let r = r.trim_end_matches('/');
    p == r || p.starts_with(&format!("{r}/"))
}

fn response(status: StatusCode, ctype: &str, body: Bytes, head: bool) -> Response {
    let mut resp = if head {
        Response::new(Body::empty())
    } else {
        Response::new(Body::from(body))
    };
    *resp.status_mut() = status;
    if let Ok(v) = HeaderValue::from_str(ctype) {
        resp.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

pub async fn serve(inner: &Arc<Inner>, req: Request<Body>) -> Response {
    let Some(cfg) = inner.cfg.serve.as_ref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let head = req.method() == Method::HEAD;
    if req.method() != Method::GET && !head {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let url_path = req.uri().path();
    let Some(mut file) = resolve(&cfg.dir, url_path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if file.is_dir() {
        file = file.join(&cfg.index);
    }
    if !file.is_file() {
        // Single-page apps: extension-less paths fall back to the index.
        let has_ext = Path::new(url_path).extension().is_some();
        if has_ext {
            return response(
                StatusCode::NOT_FOUND,
                "text/plain; charset=utf-8",
                Bytes::from_static(b"not found"),
                head,
            );
        }
        file = cfg.dir.join(&cfg.index);
    }
    let Ok(data) = tokio::fs::read(&file).await else {
        return response(
            StatusCode::NOT_FOUND,
            "text/plain; charset=utf-8",
            Bytes::from_static(b"not found"),
            head,
        );
    };
    let ctype = content_type(&file);
    if ctype.starts_with("text/html") {
        let html = String::from_utf8_lossy(&data);
        return response(
            StatusCode::OK,
            ctype,
            Bytes::from(inject_prelude(&html, &inner.prelude)),
            head,
        );
    }
    let data = Bytes::from(data);
    if ctype.starts_with("text/javascript") && is_under(&file, &cfg.root) {
        if let Some(lang) = rd_scan::Lang::from_path(&file).filter(|l| l.is_js_family()) {
            let rel = rd_scan::walk::rel_path(&cfg.source_dir, &file);
            // Scanning is CPU work: off the async runtime.
            let job = {
                let (inner, source, rel, data) =
                    (inner.clone(), cfg.source.clone(), rel.clone(), data.clone());
                tokio::task::spawn_blocking(move || {
                    instrumented(&inner, &source, &rel, lang, &data)
                })
            };
            let done = job
                .await
                .unwrap_or_else(|e| Err(format!("instrumenting failed: {e}")));
            match done {
                Ok(body) => return response(StatusCode::OK, ctype, body, head),
                Err(e) => {
                    tracing::warn!(file = %rel, error = %e, "serving uninstrumented JavaScript");
                    inner.warn("not_instrumented", &rel, &format!("{rel}: {e}"));
                }
            }
        }
    }
    response(StatusCode::OK, ctype, data, head)
}

/// Instrument once per (path, content); later requests are served from the cache.
fn instrumented(
    inner: &Inner,
    source: &str,
    rel: &str,
    lang: rd_scan::Lang,
    data: &[u8],
) -> Result<Bytes, String> {
    let mut key_input = Vec::with_capacity(rel.len() + 1 + data.len());
    key_input.extend_from_slice(rel.as_bytes());
    key_input.push(0);
    key_input.extend_from_slice(data);
    let key = rd_model::sha256_hex(&key_input);
    if let Ok(reg) = inner.registry.read() {
        if let Some(Some(body)) = reg.scripts.get(rel, &key) {
            return Ok(body);
        }
    }
    let text = std::str::from_utf8(data).map_err(|_| "not UTF-8".to_string())?;
    let scanned = rd_scan::scan_source(source, rel, lang, text).map_err(|e| e.to_string())?;
    let mut reg = inner
        .registry
        .write()
        .map_err(|_| "registry poisoned".to_string())?;
    if let Some(Some(body)) = reg.scripts.get(rel, &key) {
        return Ok(body);
    }
    let idx = reg.files.len() as u32;
    reg.files
        .push(scanned.blocks.iter().map(|b| Some(b.id.clone())).collect());
    let body = Bytes::from(instrument_js(text, &scanned, idx, &inner.prelude));
    reg.scripts.put(rel, key, Some(body.clone()));
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_stays_inside_the_served_folder() {
        let dir = Path::new("/srv/www");
        assert_eq!(
            resolve(dir, "/app.js"),
            Some(PathBuf::from("/srv/www/app.js"))
        );
        assert_eq!(resolve(dir, "/a/../../outside/file.txt"), None);
        assert_eq!(resolve(dir, "/%2e%2e/outside.txt"), None);
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("/a%20b.js"), "/a b.js");
        assert_eq!(percent_decode("/100%"), "/100%");
    }
}
