// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Errors. Messages never contain a token.

use crate::ProviderKind;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// `relicdig auth login <provider>` plus `--host` for a non-cloud host.
pub fn login_command(kind: ProviderKind, host: &str) -> String {
    if host == kind.default_host() {
        format!("relicdig auth login {kind}")
    } else {
        format!("relicdig auth login {kind} --host {host}")
    }
}

#[derive(thiserror::Error, Debug)]
pub enum Error {
    /// HTTP 401, or a refresh token the provider no longer accepts.
    #[error(
        "{} ({host}) rejected the credential{detail}; run `{}` to log in again, or set RELICDIG_{}_TOKEN",
        kind.display_name(), login_command(*kind, host), kind.env_name()
    )]
    Unauthorized {
        kind: ProviderKind,
        host: String,
        /// e.g. ` (HTTP 401)`
        detail: String,
    },
    /// HTTP 404: missing, or invisible to this credential.
    #[error("{what} was not found on {host}, or this credential has no access to it (HTTP 404)")]
    NotFound { what: String, host: String },
    /// HTTP 403.
    #[error("{} ({host}) refused the request (HTTP 403): {message}", kind.display_name())]
    Forbidden {
        kind: ProviderKind,
        host: String,
        message: String,
    },
    /// Any other HTTP error status.
    #[error("{} ({host}) answered HTTP {status} for {what}: {message}", kind.display_name())]
    Status {
        kind: ProviderKind,
        host: String,
        status: u16,
        what: String,
        message: String,
    },
    #[error("cannot reach {host}: {message}")]
    Network { host: String, message: String },
    #[error("{0}")]
    Login(String),
    /// No credential where one is needed.
    #[error(
        "no {} credential for {host}; run `{}`, or set RELICDIG_{}_TOKEN",
        kind.display_name(), login_command(*kind, host), kind.env_name()
    )]
    NoCredential { kind: ProviderKind, host: String },
    #[error("{0}")]
    Unsupported(String),
    #[error("{0}")]
    Usage(String),
    #[error("{0}")]
    Git(String),
    #[error("{0}")]
    Store(String),
    #[error("unexpected answer from {host}: {message}")]
    Decode { host: String, message: String },
    #[error("{path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

impl Error {
    pub(crate) fn io(path: &std::path::Path, source: std::io::Error) -> Error {
        Error::Io {
            path: path.display().to_string(),
            source,
        }
    }

    /// The user must log in (again) or fix a credential.
    pub fn is_auth(&self) -> bool {
        matches!(
            self,
            Error::Unauthorized { .. } | Error::NoCredential { .. }
        )
    }
}
