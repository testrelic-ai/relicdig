// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! Logging through `tracing`, with every token redacted before it is written.
//!
//! Values matching known token prefixes (`ghp_`, `gho_`, `ghu_`, `github_pat_`,
//! `glpat-`, `ATATT`, JWTs) and every secret registered with
//! [`register_secret`] are replaced by `[REDACTED]`.

use std::io::{self, Write};
use std::path::Path;
use std::sync::{LazyLock, Mutex, RwLock};

use regex::Regex;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

static PATTERNS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?:ghp_|gho_|ghu_|ghs_|ghr_|github_pat_)[A-Za-z0-9_]{10,}",
        r"|glpat-[A-Za-z0-9_\-]{10,}",
        r"|ATATT[A-Za-z0-9_\-=]{10,}",
        r"|eyJ[A-Za-z0-9_\-]{6,}\.[A-Za-z0-9_\-]{6,}\.[A-Za-z0-9_\-]{6,}",
        r"|(?i:authorization:\s*(?:bearer|basic)\s+)[A-Za-z0-9+/=_\-.]+",
    ))
    .expect("valid regex")
});

static SECRETS: LazyLock<RwLock<Vec<String>>> = LazyLock::new(|| RwLock::new(Vec::new()));

/// Redact this exact value from every log line from now on. Provider clients
/// register every token they load (milestone M6).
#[cfg_attr(not(test), allow(dead_code))]
pub fn register_secret(secret: &str) {
    if secret.len() >= 6 {
        if let Ok(mut s) = SECRETS.write() {
            s.push(secret.to_string());
        }
    }
}

/// Replace known token shapes and registered secrets.
pub fn redact(text: &str) -> String {
    let mut out = PATTERNS
        .replace_all(text, |caps: &regex::Captures<'_>| {
            let m = &caps[0];
            // keep the `Authorization: Bearer ` prefix readable
            match m
                .to_ascii_lowercase()
                .find("bearer ")
                .or_else(|| m.to_ascii_lowercase().find("basic "))
            {
                Some(i) => {
                    let cut = i + m[i..].find(' ').unwrap_or(0) + 1;
                    format!("{}[REDACTED]", &m[..cut])
                }
                None => "[REDACTED]".to_string(),
            }
        })
        .into_owned();
    if let Ok(secrets) = SECRETS.read() {
        for s in secrets.iter() {
            if out.contains(s.as_str()) {
                out = out.replace(s.as_str(), "[REDACTED]");
            }
        }
    }
    out
}

/// A writer that redacts each formatted line before passing it on.
pub struct Redacting<W: Write> {
    inner: W,
}

impl<W: Write> Write for Redacting<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        self.inner.write_all(redact(&text).as_bytes())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct Sinks {
    file: Option<Mutex<std::fs::File>>,
    stderr: bool,
}

/// The current run's `logs/relicstratum.log`, once a run folder exists.
static RUN_LOG: LazyLock<Mutex<Option<std::fs::File>>> = LazyLock::new(|| Mutex::new(None));

/// Also write logs to this run's log file from now on.
pub fn set_run_log(path: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        if let Ok(mut slot) = RUN_LOG.lock() {
            *slot = Some(f);
        }
    }
}

struct SinkWriter<'a> {
    sinks: &'a Sinks,
}

impl Write for SinkWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.sinks.stderr {
            let _ = io::stderr().write_all(buf);
        }
        if let Some(f) = &self.sinks.file {
            if let Ok(mut f) = f.lock() {
                let _ = f.write_all(buf);
            }
        }
        if let Ok(mut slot) = RUN_LOG.lock() {
            if let Some(f) = slot.as_mut() {
                let _ = f.write_all(buf);
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct MakeSink(Sinks);

impl<'a> MakeWriter<'a> for MakeSink {
    type Writer = Redacting<SinkWriter<'a>>;

    fn make_writer(&'a self) -> Self::Writer {
        Redacting {
            inner: SinkWriter { sinks: &self.0 },
        }
    }
}

/// Set up logging. `-v` shows info, `-vv` debug, `-vvv` trace; `RELICSTRATUM_LOG` overrides.
pub fn init(verbose: u8, log_file: Option<&Path>) -> anyhow::Result<()> {
    // Run logs always get info; -vv / -vvv add debug and trace (and echo to stderr).
    let level = match verbose {
        0 | 1 => "info",
        2 => "debug",
        _ => "trace",
    };
    let filter = std::env::var("RELICSTRATUM_LOG")
        .ok()
        .and_then(|v| EnvFilter::try_new(v).ok())
        .unwrap_or_else(|| EnvFilter::new(format!("{level},hyper=warn,hyper_util=warn,reqwest=warn,tungstenite=warn,tokio_tungstenite=warn")));
    let file = match log_file {
        Some(p) => {
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).ok();
            }
            Some(Mutex::new(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(p)?,
            ))
        }
        None => None,
    };
    let sinks = Sinks {
        stderr: verbose > 1 || std::env::var_os("RELICSTRATUM_LOG").is_some(),
        file,
    };
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_target(true)
        .with_writer(MakeSink(sinks))
        .try_init();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_token_shapes_and_registered_secrets() {
        register_secret("s3cr3t-value-123");
        let line = "token=ghp_abcdefghijklmnop1234 glpat-abcdefghijklmnop Authorization: Bearer abc.def-ghi pw=s3cr3t-value-123 jwt=eyJhbGciOi.eyJzdWIiOi.c2lnbmF0dXJl";
        let r = redact(line);
        assert!(!r.contains("ghp_abc"), "{r}");
        assert!(!r.contains("glpat-abc"), "{r}");
        assert!(!r.contains("abc.def-ghi"), "{r}");
        assert!(!r.contains("s3cr3t-value-123"), "{r}");
        assert!(!r.contains("eyJhbGciOi"), "{r}");
        assert!(r.contains("Authorization: Bearer [REDACTED]"), "{r}");
    }
}
