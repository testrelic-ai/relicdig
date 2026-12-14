// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `relicdig auth login | status | logout`.

use std::io::{IsTerminal, Read, Write};

use anyhow::{Context, Result};
use rd_git::creds::{Storage, from_environment};
use rd_git::{Credential, LoginPrompt, Origin, ProviderKind, TokenType};
use secrecy::SecretString;
use serde_json::json;

use crate::cli::ProviderArg;
use crate::exit::{Code, fail};
use crate::gitsrc::{self, builtin_client_id, host_or_default, kind_arg, lookup};
use crate::output::{Out, Style};

/// When a stored token expires, in words.
pub fn expiry(at: Option<i64>) -> String {
    let Some(at) = at else {
        return "does not expire".into();
    };
    let when = time::OffsetDateTime::from_unix_timestamp(at)
        .ok()
        .and_then(|t| {
            t.format(&time::macros::format_description!(
                "[year]-[month]-[day] [hour]:[minute] UTC"
            ))
            .ok()
        })
        .unwrap_or_else(|| at.to_string());
    if at <= rd_git::now_unix() {
        format!("expired {when}")
    } else {
        format!("expires {when}")
    }
}

fn no_client_id(kind: ProviderKind, host: &str) -> anyhow::Error {
    let cloud = host == kind.default_host();
    let why = if cloud {
        format!(
            "this build of RelicDig has no {} OAuth app compiled in",
            kind.display_name()
        )
    } else {
        format!(
            "a self-hosted {} needs its own OAuth app",
            kind.display_name()
        )
    };
    fail(
        Code::Usage,
        format!(
            "{why}.\n  fix: pipe a token into `relicdig auth login {kind}{} --with-token` (see docs/providers.md for the scopes it needs), set RELICDIG_{}_TOKEN, or pass the client ID of an OAuth app you registered with `--client-id ID`",
            if cloud {
                String::new()
            } else {
                format!(" --host {host}")
            },
            kind.env_name()
        ),
    )
}

/// Read a token (and, for Bitbucket, an email) from stdin.
fn token_from_stdin(kind: ProviderKind, host: &str) -> Result<Credential> {
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .context("cannot read the token from stdin")?;
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let (username, token) = match (kind, lines.as_slice()) {
        (_, [token]) => (None, token.to_string()),
        (ProviderKind::Bitbucket, [email, token]) => (Some(email.to_string()), token.to_string()),
        (ProviderKind::Bitbucket, _) => {
            return Err(fail(
                Code::Usage,
                "expected your Atlassian account email and an API token on two lines (or a repository or workspace access token on one)",
            ));
        }
        _ => {
            return Err(fail(
                Code::Usage,
                "expected one token on stdin, e.g. `echo $TOKEN | relicdig auth login github --with-token`",
            ));
        }
    };
    let token_type = match kind {
        ProviderKind::Azure if rd_git::azure::is_jwt(&token) => TokenType::Ci,
        _ => TokenType::Pat,
    };
    let mut c = Credential::from_token(
        kind,
        host,
        SecretString::from(token),
        token_type,
        Origin::Login,
    );
    c.username = username.or_else(|| {
        (kind == ProviderKind::Bitbucket)
            .then(|| lookup("RELICDIG_BITBUCKET_EMAIL"))
            .flatten()
    });
    Ok(c)
}

fn show_prompt(p: &LoginPrompt) {
    let mut err = std::io::stderr().lock();
    match p {
        LoginPrompt::Device {
            uri,
            code,
            complete,
            expires_in,
        } => {
            let _ = writeln!(
                err,
                "Open {uri} and enter the code {code} (valid for {} minutes).",
                (expires_in / 60).max(1)
            );
            if let Some(c) = complete {
                let _ = writeln!(err, "Or open {c}");
            }
        }
        LoginPrompt::Browser { url } => {
            let _ = writeln!(
                err,
                "Open this link in a browser on this machine to log in:\n  {url}"
            );
        }
    }
    let _ = writeln!(err, "Waiting for the login to finish…");
    let _ = err.flush();
}

pub async fn login(
    provider: ProviderArg,
    host: Option<&str>,
    with_token: bool,
    client_id: Option<&str>,
    insecure_storage: bool,
    out: &Out,
) -> Result<Code> {
    let kind = kind_arg(provider);
    let client = gitsrc::client(kind, host)?;
    let host = client.endpoints().host.clone();
    let store = gitsrc::store()?;
    let storage = if insecure_storage {
        Storage::File
    } else {
        Storage::Keychain
    };
    if storage == Storage::Keychain && !store.keychain_enabled() {
        return Err(fail(
            Code::Usage,
            "RELICDIG_NO_KEYRING is set, so the OS keychain is off; add --insecure-storage to keep the token in a file only you can read",
        ));
    }
    let mut cred = if with_token {
        if std::io::stdin().is_terminal() {
            eprintln!("Paste the token, then press Enter and Ctrl+D (Ctrl+Z, Enter on Windows):");
        }
        token_from_stdin(kind, &host)?
    } else {
        if kind == ProviderKind::Bitbucket {
            return Err(fail(
                Code::Usage,
                "Bitbucket Cloud has no device login.\n  fix: create an API token (Atlassian account settings → Security → API tokens, with the Bitbucket scopes in docs/providers.md) and pipe your account email and the token on two lines into `relicdig auth login bitbucket --with-token`",
            ));
        }
        let builtin = if host == kind.default_host() {
            builtin_client_id(kind)
        } else {
            None
        };
        let Some(id) = client_id.or(builtin) else {
            return Err(no_client_id(kind, &host));
        };
        client.login_device(id, &show_prompt).await?
    };
    gitsrc::register(client.as_ref(), &cred);
    let account = client
        .whoami(&cred)
        .await
        .context("checking the new credential")?;
    cred.login = Some(account.login.clone());
    if cred.scopes.is_empty() {
        cred.scopes = account.scopes.clone().unwrap_or_default();
    }
    store.save(&cred, storage)?;
    out.event(
        "auth_login",
        json!({ "provider": kind.as_str(), "host": host, "login": account.login, "storage": storage.as_str() }),
    );
    out.result(&format!(
        "{} Logged in to {host} as {} ({})",
        out.paint(Style::Green, "✓"),
        account.login,
        storage.as_str()
    ));
    if let Some(env) = from_environment(kind, &host, &lookup) {
        out.warn(&format!(
            "{} is set and takes precedence over this login",
            match env.origin {
                Origin::Env(v) | Origin::Ci(v) => v,
                _ => String::new(),
            }
        ));
    }
    Ok(Code::Success)
}

pub fn status(out: &Out) -> Result<Code> {
    let store = gitsrc::store()?;
    let accounts = store.accounts()?;
    let mut shown = 0;
    for kind in ProviderKind::ALL {
        let mut hosts: Vec<String> = accounts
            .iter()
            .filter(|a| a.provider == kind)
            .map(|a| a.host.clone())
            .collect();
        hosts.push(kind.default_host().to_string());
        hosts.sort();
        hosts.dedup();
        for host in hosts {
            if let Some(c) = from_environment(kind, &host, &lookup) {
                let var = match &c.origin {
                    Origin::Env(v) | Origin::Ci(v) => v.clone(),
                    _ => String::new(),
                };
                out.event(
                    "auth_account",
                    json!({ "provider": kind.as_str(), "host": host, "source": var, "active": true }),
                );
                out.result(&format!(
                    "{:<9} {host}  token from {var}{} (active)",
                    kind.as_str(),
                    if c.token_type == TokenType::CiJob {
                        ", clone only"
                    } else {
                        ""
                    }
                ));
                shown += 1;
            }
        }
        for a in accounts.iter().filter(|a| a.provider == kind) {
            let active = from_environment(kind, &a.host, &lookup).is_none();
            out.event(
                "auth_account",
                json!({
                    "provider": kind.as_str(), "host": a.host, "login": a.login,
                    "scopes": a.scopes, "expires_at": a.expires_at,
                    "storage": a.storage.as_str(), "active": active,
                }),
            );
            let scopes = if a.scopes.is_empty() {
                "scopes not reported".to_string()
            } else {
                format!("scopes {}", a.scopes.join(", "))
            };
            out.result(&format!(
                "{:<9} {}  {}  {scopes} · {} · {}{}",
                kind.as_str(),
                a.host,
                a.login,
                expiry(a.expires_at),
                a.storage.as_str(),
                if active {
                    ""
                } else {
                    " (overridden by a variable)"
                }
            ));
            shown += 1;
        }
    }
    if shown == 0 {
        out.result("No Git credentials. Log in with `relicdig auth login github` (or gitlab, bitbucket, azure), or set RELICDIG_<PROVIDER>_TOKEN.");
    }
    Ok(Code::Success)
}

pub fn logout(provider: ProviderArg, host: Option<&str>, out: &Out) -> Result<Code> {
    let kind = kind_arg(provider);
    let host = host_or_default(kind, host);
    let store = gitsrc::store()?;
    let gone = store.remove(kind, &host)?;
    out.event(
        "auth_logout",
        json!({ "provider": kind.as_str(), "host": host, "removed": gone.iter().map(|a| a.login.clone()).collect::<Vec<_>>() }),
    );
    if gone.is_empty() {
        out.result(&format!("No stored login for {kind} on {host}."));
    } else {
        let names: Vec<&str> = gone.iter().map(|a| a.login.as_str()).collect();
        out.result(&format!("Logged out of {host} ({})", names.join(", ")));
    }
    if let Some(c) = from_environment(kind, &host, &lookup) {
        if let Origin::Env(v) | Origin::Ci(v) = c.origin {
            out.warn(&format!("{v} is still set and still gives access"));
        }
    }
    Ok(Code::Success)
}
