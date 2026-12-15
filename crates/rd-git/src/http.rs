// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The HTTP client every provider shares, with the status-to-error mapping.

use std::time::Duration;

use reqwest::header::HeaderMap;
use reqwest::{RequestBuilder, Response};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{Error, ProviderKind, Result};

pub(crate) struct Http {
    pub client: reqwest::Client,
    pub kind: ProviderKind,
    pub host: String,
}

impl Http {
    pub fn new(kind: ProviderKind, host: &str) -> Result<Http> {
        // reqwest is built without a default crypto provider; install ring once
        // (a no-op when the CLI already did). See docs/decisions/0002.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .user_agent(concat!("relicdig/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(90))
            .build()
            .map_err(|e| Error::Network {
                host: host.into(),
                message: format!("cannot set up the HTTP client: {e}"),
            })?;
        Ok(Http {
            client,
            kind,
            host: host.into(),
        })
    }

    /// Send, and turn an error status into an [`Error`]. `what` names the
    /// thing asked for, for "not found" messages.
    pub async fn send(&self, rb: RequestBuilder, what: &str) -> Result<Response> {
        let resp = rb.send().await.map_err(|e| Error::Network {
            host: self.host.clone(),
            message: e.without_url().to_string(),
        })?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let body = resp.text().await.unwrap_or_default();
        Err(self.status_error(status.as_u16(), what, &body))
    }

    pub fn status_error(&self, status: u16, what: &str, body: &str) -> Error {
        let message = excerpt(body);
        match status {
            401 => Error::Unauthorized {
                kind: self.kind,
                host: self.host.clone(),
                detail: " (HTTP 401)".into(),
            },
            404 => Error::NotFound {
                what: what.into(),
                host: self.host.clone(),
            },
            403 => Error::Forbidden {
                kind: self.kind,
                host: self.host.clone(),
                message,
            },
            s => Error::Status {
                kind: self.kind,
                host: self.host.clone(),
                status: s,
                what: what.into(),
                message,
            },
        }
    }

    /// Send and parse a JSON answer, with its headers.
    pub async fn json_h<T: DeserializeOwned>(
        &self,
        rb: RequestBuilder,
        what: &str,
    ) -> Result<(T, HeaderMap)> {
        let resp = self.send(rb, what).await?;
        let headers = resp.headers().clone();
        let bytes = resp.bytes().await.map_err(|e| Error::Network {
            host: self.host.clone(),
            message: e.without_url().to_string(),
        })?;
        let v = serde_json::from_slice(&bytes).map_err(|e| self.decode(what, e))?;
        Ok((v, headers))
    }

    pub async fn json<T: DeserializeOwned>(&self, rb: RequestBuilder, what: &str) -> Result<T> {
        Ok(self.json_h(rb, what).await?.0)
    }

    pub fn decode(&self, what: &str, e: impl std::fmt::Display) -> Error {
        Error::Decode {
            host: self.host.clone(),
            message: format!("{what}: {e}"),
        }
    }
}

/// A short, one-line message from an error body: the JSON `message`,
/// `error_description` or `error` when there is one.
pub(crate) fn excerpt(body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        for key in ["message", "error_description", "errorMessage"] {
            if let Some(s) = v.get(key).and_then(Value::as_str) {
                return one_line(s);
            }
        }
        if let Some(s) = v.pointer("/error/message").and_then(Value::as_str) {
            return one_line(s);
        }
        if let Some(s) = v.get("error").and_then(Value::as_str) {
            return one_line(s);
        }
    }
    one_line(body)
}

fn one_line(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > 200 {
        let cut: String = s.chars().take(200).collect();
        format!("{cut}…")
    } else if s.is_empty() {
        "(no message)".into()
    } else {
        s
    }
}

/// The `rel="next"` URL of an RFC 8288 `Link` header.
pub(crate) fn next_link(headers: &HeaderMap) -> Option<String> {
    let link = headers.get("link")?.to_str().ok()?;
    for part in link.split(',') {
        let mut pieces = part.split(';');
        let url = pieces.next()?.trim();
        if pieces.any(|p| {
            let p = p.trim().replace(' ', "");
            p == "rel=\"next\"" || p == "rel=next"
        }) {
            return Some(
                url.trim_start_matches('<')
                    .trim_end_matches('>')
                    .to_string(),
            );
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_header_next() {
        let mut h = HeaderMap::new();
        h.insert(
            "link",
            "<https://api.github.com/user/repos?page=2>; rel=\"next\", <https://api.github.com/user/repos?page=5>; rel=\"last\""
                .parse()
                .unwrap(),
        );
        assert_eq!(
            next_link(&h).as_deref(),
            Some("https://api.github.com/user/repos?page=2")
        );
        h.insert("link", "<https://x/?page=1>; rel=\"prev\"".parse().unwrap());
        assert_eq!(next_link(&h), None);
    }

    #[test]
    fn excerpts() {
        assert_eq!(
            excerpt(r#"{"message":"Bad credentials"}"#),
            "Bad credentials"
        );
        assert_eq!(
            excerpt(r#"{"error":{"message":"nope"}}"#),
            "nope",
            "Bitbucket's error shape"
        );
        assert_eq!(excerpt(""), "(no message)");
    }
}
