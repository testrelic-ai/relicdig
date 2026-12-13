// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! A thin Chrome DevTools Protocol client over a WebSocket.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use crate::{CollectError, Result};

/// What `Debugger.scriptParsed` told us about a script.
#[derive(Debug, Clone)]
pub struct ScriptInfo {
    pub url: String,
    pub source_map_url: Option<String>,
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, String>>>>>;

pub struct Cdp {
    tx: mpsc::UnboundedSender<Message>,
    pending: Pending,
    next_id: Arc<AtomicU64>,
    pub scripts: Arc<Mutex<HashMap<String, ScriptInfo>>>,
    closed: Arc<AtomicBool>,
    /// The app is exiting and Node is only waiting for us to disconnect.
    exiting: Arc<AtomicBool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for Cdp {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

/// GET a path from a local HTTP server (the inspector's `/json/list`).
pub async fn http_get_local(port: u16, path: &str) -> std::io::Result<String> {
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    s.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )
    .await?;
    // The inspector keeps the connection open, so read exactly Content-Length bytes.
    let read = async {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = s.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                let len = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok());
                if let Some(len) = len {
                    if buf.len() >= end + 4 + len {
                        return Ok::<String, std::io::Error>(
                            String::from_utf8_lossy(&buf[end + 4..end + 4 + len]).into_owned(),
                        );
                    }
                }
            }
        }
        let text = String::from_utf8_lossy(&buf);
        Ok(text
            .split_once("\r\n\r\n")
            .map(|(_, b)| b.to_string())
            .unwrap_or_default())
    };
    tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "inspector HTTP timeout"))?
}

impl Cdp {
    pub async fn connect(ws_url: &str) -> Result<Cdp> {
        let (ws, _) = tokio_tungstenite::connect_async(ws_url)
            .await
            .map_err(|e| CollectError::Protocol(format!("cannot connect to {ws_url}: {e}")))?;
        let (mut sink, mut stream) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let scripts = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let exiting = Arc::new(AtomicBool::new(false));
        let next_id = Arc::new(AtomicU64::new(1_000_000));

        let writer = tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if sink.send(msg).await.is_err() {
                    break;
                }
            }
        });

        let reader = {
            let pending = pending.clone();
            let scripts = scripts.clone();
            let closed = closed.clone();
            let exiting = exiting.clone();
            let tx = tx.clone();
            let next_id = next_id.clone();
            tokio::spawn(async move {
                while let Some(Ok(msg)) = stream.next().await {
                    let text = match msg {
                        Message::Text(t) => t.to_string(),
                        Message::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
                        Message::Close(_) => break,
                        _ => continue,
                    };
                    let Ok(v) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if let Some(id) = v.get("id").and_then(Value::as_u64) {
                        let waiter = pending.lock().ok().and_then(|mut p| p.remove(&id));
                        if let Some(w) = waiter {
                            let res = match v.get("error") {
                                Some(e) => Err(e.to_string()),
                                None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                            };
                            let _ = w.send(res);
                        }
                        continue;
                    }
                    match v.get("method").and_then(Value::as_str) {
                        Some("Debugger.scriptParsed") => {
                            let p = &v["params"];
                            if let (Some(id), Some(url)) =
                                (p["scriptId"].as_str(), p["url"].as_str())
                            {
                                let smu = p["sourceMapURL"]
                                    .as_str()
                                    .filter(|s| !s.is_empty())
                                    .map(String::from);
                                if let Ok(mut s) = scripts.lock() {
                                    s.insert(
                                        id.to_string(),
                                        ScriptInfo {
                                            url: url.to_string(),
                                            source_map_url: smu,
                                        },
                                    );
                                }
                            }
                        }
                        // With a session attached, a crashing or exiting Node process does not
                        // exit: it waits for the debugger to disconnect. Treat that as dead.
                        Some("NodeRuntime.waitingForDisconnect") => {
                            exiting.store(true, Ordering::SeqCst)
                        }
                        Some("Runtime.executionContextDestroyed") => {
                            if v["params"]["executionContextId"].as_u64() == Some(1) {
                                exiting.store(true, Ordering::SeqCst);
                            }
                        }
                        // Never leave the app paused (`--inspect-brk`, `debugger;` statements).
                        Some("Debugger.paused") => {
                            let id = next_id.fetch_add(1, Ordering::SeqCst);
                            let _ = tx.send(Message::Text(
                                json!({ "id": id, "method": "Debugger.resume" })
                                    .to_string()
                                    .into(),
                            ));
                        }
                        _ => {}
                    }
                }
                closed.store(true, Ordering::SeqCst);
                if let Ok(mut p) = pending.lock() {
                    for (_, w) in p.drain() {
                        let _ = w.send(Err("inspector connection closed".into()));
                    }
                }
            })
        };

        Ok(Cdp {
            tx,
            pending,
            next_id: Arc::new(AtomicU64::new(1)),
            scripts,
            closed,
            exiting,
            tasks: vec![writer, reader],
        })
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn is_exiting(&self) -> bool {
        self.exiting.load(Ordering::SeqCst)
    }

    /// Close the WebSocket so a process waiting for the debugger can exit.
    pub fn close(&self) {
        let _ = self.tx.send(Message::Close(None));
    }

    /// Send a command and wait for its result.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        if self.is_closed() {
            return Err(CollectError::NotRunning);
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (otx, orx) = oneshot::channel();
        if let Ok(mut p) = self.pending.lock() {
            p.insert(id, otx);
        }
        let msg = json!({ "id": id, "method": method, "params": params }).to_string();
        self.tx
            .send(Message::Text(msg.into()))
            .map_err(|_| CollectError::Protocol("inspector connection closed".into()))?;
        match tokio::time::timeout(Duration::from_secs(60), orx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(CollectError::Protocol(format!("{method}: {e}"))),
            Ok(Err(_)) => Err(CollectError::Protocol(format!("{method}: no reply"))),
            Err(_) => Err(CollectError::Protocol(format!("{method}: timed out"))),
        }
    }
}
