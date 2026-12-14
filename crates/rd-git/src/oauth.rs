// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! OAuth 2.0 for public clients: the device authorization grant (RFC 8628),
//! refresh, and authorization code with PKCE on a `127.0.0.1` redirect.

use std::time::Duration;

use reqwest::header::ACCEPT;
use secrecy::SecretString;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::Instant;

use crate::http::Http;
use crate::{Credential, Error, LoginPrompt, Origin, Prompt, ProviderKind, Result, TokenType};

pub(crate) const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

#[derive(Deserialize)]
struct DeviceStart {
    device_code: String,
    user_code: String,
    #[serde(alias = "verification_url")]
    verification_uri: String,
    #[serde(default)]
    verification_uri_complete: Option<String>,
    #[serde(default, deserialize_with = "lenient_u64")]
    expires_in: Option<u64>,
    #[serde(default, deserialize_with = "lenient_u64")]
    interval: Option<u64>,
}

/// A token endpoint's answer. Not `Debug`: it holds tokens as plain text
/// until [`TokenResponse::into_credential`] wraps them.
#[derive(Deserialize, Default)]
pub(crate) struct TokenResponse {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default, deserialize_with = "lenient_u64")]
    expires_in: Option<u64>,
    /// Space-separated (GitLab, Entra) or comma-separated (GitHub).
    #[serde(default, deserialize_with = "lenient_scope")]
    scope: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
    #[serde(default, deserialize_with = "lenient_u64")]
    interval: Option<u64>,
}

fn lenient_u64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

fn lenient_scope<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => Some(s),
        Value::Array(a) => Some(
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    })
}

impl TokenResponse {
    /// Wrap the tokens. `None` when there is no access token.
    pub fn into_credential(
        self,
        kind: ProviderKind,
        host: &str,
        client_id: &str,
    ) -> Option<Credential> {
        let access = self.access_token.filter(|t| !t.is_empty())?;
        let scopes = self
            .scope
            .map(|s| {
                s.split([' ', ','])
                    .filter(|p| !p.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        Some(Credential {
            kind,
            host: host.into(),
            token: SecretString::from(access),
            refresh_token: self
                .refresh_token
                .filter(|t| !t.is_empty())
                .map(SecretString::from),
            expires_at: self
                .expires_in
                .filter(|s| *s > 0)
                .map(|s| crate::now_unix() + s as i64),
            token_type: TokenType::Oauth,
            username: None,
            login: None,
            scopes,
            client_id: Some(client_id.into()),
            origin: Origin::Login,
        })
    }
}

/// One device flow.
pub(crate) struct DeviceFlow<'a> {
    pub http: &'a Http,
    pub start_url: String,
    pub token_url: String,
    pub start_form: Vec<(&'static str, String)>,
    /// Sent with every poll, besides `grant_type` and `device_code`.
    pub poll_form: Vec<(&'static str, String)>,
    /// One second of the provider's polling interval.
    pub unit: Duration,
}

pub(crate) async fn device_flow(f: DeviceFlow<'_>, prompt: Prompt<'_>) -> Result<TokenResponse> {
    let start: DeviceStart = f
        .http
        .json(
            f.http
                .client
                .post(&f.start_url)
                .header(ACCEPT, "application/json")
                .form(&f.start_form),
            "the device login endpoint",
        )
        .await?;
    let expires_in = start.expires_in.unwrap_or(900);
    prompt(&LoginPrompt::Device {
        uri: start.verification_uri.clone(),
        code: start.user_code.clone(),
        complete: start.verification_uri_complete.clone(),
        expires_in,
    });
    let mut interval = start.interval.unwrap_or(5).max(1);
    let deadline = Instant::now() + f.unit * expires_in as u32;
    loop {
        tokio::time::sleep(f.unit * interval as u32).await;
        if Instant::now() > deadline {
            return Err(Error::Login(
                "the login code expired before it was entered; run the login again".into(),
            ));
        }
        let mut form = f.poll_form.clone();
        form.push(("grant_type", DEVICE_GRANT.into()));
        form.push(("device_code", start.device_code.clone()));
        let resp = f
            .http
            .client
            .post(&f.token_url)
            .header(ACCEPT, "application/json")
            .form(&form)
            .send()
            .await
            .map_err(|e| Error::Network {
                host: f.http.host.clone(),
                message: e.without_url().to_string(),
            })?;
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        let tr: TokenResponse = serde_json::from_str(&body).unwrap_or_default();
        if tr.access_token.as_deref().is_some_and(|t| !t.is_empty()) {
            return Ok(tr);
        }
        match tr.error.as_deref() {
            Some("authorization_pending") => {}
            Some("slow_down") => interval = (interval + 5).max(tr.interval.unwrap_or(0)),
            Some("expired_token") | Some("code_expired") => {
                return Err(Error::Login(
                    "the login code expired before it was entered; run the login again".into(),
                ));
            }
            Some("access_denied") | Some("authorization_declined") => {
                return Err(Error::Login("the login was denied in the browser".into()));
            }
            Some(other) => {
                return Err(Error::Login(format!(
                    "login failed: {other}{}",
                    tr.error_description
                        .map(|d| format!(" ({})", crate::http::excerpt(&d)))
                        .unwrap_or_default()
                )));
            }
            None => return Err(f.http.status_error(status, "the token endpoint", &body)),
        }
    }
}

/// Exchange a refresh token. An `invalid_grant` means the user must log in again.
pub(crate) async fn refresh(
    http: &Http,
    token_url: &str,
    form: &[(&'static str, String)],
) -> Result<TokenResponse> {
    let resp = http
        .client
        .post(token_url)
        .header(ACCEPT, "application/json")
        .form(form)
        .send()
        .await
        .map_err(|e| Error::Network {
            host: http.host.clone(),
            message: e.without_url().to_string(),
        })?;
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    let tr: TokenResponse = serde_json::from_str(&body).unwrap_or_default();
    if tr.access_token.as_deref().is_some_and(|t| !t.is_empty()) {
        return Ok(tr);
    }
    match tr.error.as_deref() {
        Some(_) => Err(Error::Unauthorized {
            kind: http.kind,
            host: http.host.clone(),
            detail: " (the refresh token is no longer valid)".into(),
        }),
        None => Err(http.status_error(status, "the token endpoint", &body)),
    }
}

fn b64url(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The authorization code flow with PKCE (S256) and a loopback redirect.
pub(crate) struct Pkce<'a> {
    pub http: &'a Http,
    pub authorize_url: String,
    pub token_url: String,
    pub client_id: String,
    pub scope: String,
    pub port: u16,
    pub timeout: Duration,
}

pub(crate) async fn pkce(p: Pkce<'_>, prompt: Prompt<'_>) -> Result<TokenResponse> {
    let listener = TcpListener::bind(("127.0.0.1", p.port))
        .await
        .map_err(|e| {
            Error::Login(format!(
                "cannot listen on 127.0.0.1:{} for the browser's answer: {e}",
                p.port
            ))
        })?;
    let port = listener
        .local_addr()
        .map_err(|e| Error::Login(format!("cannot read the loopback port: {e}")))?
        .port();
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let verifier = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let challenge = b64url(&Sha256::digest(verifier.as_bytes()));
    let state = uuid::Uuid::new_v4().simple().to_string();
    let url = format!(
        "{}?client_id={}&redirect_uri={}&response_type=code&state={}&scope={}&code_challenge={}&code_challenge_method=S256",
        p.authorize_url,
        crate::enc(&p.client_id),
        crate::enc(&redirect),
        state,
        crate::enc(&p.scope),
        challenge
    );
    prompt(&LoginPrompt::Browser { url });
    let code = tokio::time::timeout(p.timeout, wait_for_code(&listener, &state))
        .await
        .map_err(|_| {
            Error::Login("no answer from the browser in time; run the login again".into())
        })??;
    let form = [
        ("client_id", p.client_id.clone()),
        ("code", code),
        ("grant_type", "authorization_code".into()),
        ("redirect_uri", redirect),
        ("code_verifier", verifier),
    ];
    let resp = p
        .http
        .client
        .post(&p.token_url)
        .header(ACCEPT, "application/json")
        .form(&form)
        .send()
        .await
        .map_err(|e| Error::Network {
            host: p.http.host.clone(),
            message: e.without_url().to_string(),
        })?;
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    let tr: TokenResponse = serde_json::from_str(&body).unwrap_or_default();
    if tr.access_token.as_deref().is_some_and(|t| !t.is_empty()) {
        return Ok(tr);
    }
    match tr.error {
        Some(e) => Err(Error::Login(format!("login failed: {e}"))),
        None => Err(p.http.status_error(status, "the token endpoint", &body)),
    }
}

async fn respond(sock: &mut tokio::net::TcpStream, status: &str, text: &str) {
    let page = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>RelicDig</title><p style=\"font:16px sans-serif\">{text}</p>"
    );
    let msg = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = sock.write_all(msg.as_bytes()).await;
    let _ = sock.shutdown().await;
}

/// Serve the loopback redirect until a request with the right `state` arrives.
async fn wait_for_code(listener: &TcpListener, state: &str) -> Result<String> {
    loop {
        let Ok((mut sock, _)) = listener.accept().await else {
            continue;
        };
        let mut buf = Vec::with_capacity(1024);
        let mut chunk = [0u8; 1024];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16 * 1024 {
            match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        let head = String::from_utf8_lossy(&buf);
        let target = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("");
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if path != "/callback" {
            respond(&mut sock, "404 Not Found", "Not found.").await;
            continue;
        }
        let mut code = None;
        let mut got_state = None;
        let mut error = None;
        for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
            match k.as_ref() {
                "code" => code = Some(v.into_owned()),
                "state" => got_state = Some(v.into_owned()),
                "error_description" | "error" => error = error.or(Some(v.into_owned())),
                _ => {}
            }
        }
        if got_state.as_deref() != Some(state) {
            respond(
                &mut sock,
                "400 Bad Request",
                "This answer does not belong to this login.",
            )
            .await;
            continue;
        }
        if let Some(e) = error {
            respond(
                &mut sock,
                "200 OK",
                "The login did not complete. You can close this tab.",
            )
            .await;
            return Err(Error::Login(format!(
                "the login did not complete: {}",
                crate::http::excerpt(&e)
            )));
        }
        if let Some(c) = code {
            respond(
                &mut sock,
                "200 OK",
                "RelicDig is logged in. You can close this tab.",
            )
            .await;
            return Ok(c);
        }
        respond(&mut sock, "400 Bad Request", "No code in this answer.").await;
    }
}
