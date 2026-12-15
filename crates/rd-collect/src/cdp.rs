// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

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

/// Longest wait for one inspector reply. The inspector answers even while the
/// app runs JavaScript, so no answer means the main thread is blocked.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// The message that lets a worker thread run, for a `NodeWorker.attachedToWorker`
/// event. Workers inherit `--inspect-brk` from the main thread and wait for a
/// debugger; `Runtime.runIfWaitingForDebugger` in the worker's session releases
/// it. Debugger stays off there, so it never pauses and is not measured.
fn release_worker(event: &Value, id: u64) -> Option<String> {
    let session = event["params"]["sessionId"].as_str()?;
    let inner = json!({ "id": id, "method": "Runtime.runIfWaitingForDebugger" });
    Some(
        json!({
            "id": id,
            "method": "NodeWorker.sendMessageToWorker",
            "params": { "sessionId": session, "message": inner.to_string() },
        })
        .to_string(),
    )
}

pub struct Cdp {
    tx: mpsc::UnboundedSender<Message>,
    pending: Pending,
    next_id: Arc<AtomicU64>,
    pub scripts: Arc<Mutex<HashMap<String, ScriptInfo>>>,
    closed: Arc<AtomicBool>,
    /// The app is exiting and Node is only waiting for us to disconnect.
    exiting: Arc<AtomicBool>,
    /// A call got no answer in time: the app's main thread is blocked.
    unresponsive: Arc<AtomicBool>,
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
                        // Nor any worker thread waiting for a debugger.
                        Some("NodeWorker.attachedToWorker") => {
                            let id = next_id.fetch_add(1, Ordering::SeqCst);
                            if let Some(msg) = release_worker(&v, id) {
                                let _ = tx.send(Message::Text(msg.into()));
                            }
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
            unresponsive: Arc::new(AtomicBool::new(false)),
            tasks: vec![writer, reader],
        })
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn is_exiting(&self) -> bool {
        self.exiting.load(Ordering::SeqCst)
    }

    pub fn is_unresponsive(&self) -> bool {
        self.unresponsive.load(Ordering::SeqCst)
    }

    /// Close the WebSocket so a process waiting for the debugger can exit.
    pub fn close(&self) {
        let _ = self.tx.send(Message::Close(None));
    }

    /// Send a command and wait for its result.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.call_within(method, params, CALL_TIMEOUT).await
    }

    async fn call_within(&self, method: &str, params: Value, limit: Duration) -> Result<Value> {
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
        match tokio::time::timeout(limit, orx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(CollectError::Protocol(format!("{method}: {e}"))),
            Ok(Err(_)) => Err(CollectError::Protocol(format!("{method}: no reply"))),
            Err(_) => {
                self.unresponsive.store(true, Ordering::SeqCst);
                Err(CollectError::Protocol(format!(
                    "{method}: no answer in {}s; the backend's main thread is blocked",
                    limit.as_secs()
                )))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_is_released_in_its_own_session() {
        let event = json!({
            "method": "NodeWorker.attachedToWorker",
            "params": {
                "sessionId": "7",
                "workerInfo": { "workerId": "1", "type": "worker", "title": "w", "url": "file:///w.js" },
                "waitingForDebugger": false
            }
        });
        let msg: Value = serde_json::from_str(&release_worker(&event, 42).unwrap()).unwrap();
        assert_eq!(msg["id"], 42);
        assert_eq!(msg["method"], "NodeWorker.sendMessageToWorker");
        assert_eq!(msg["params"]["sessionId"], "7");
        let inner: Value =
            serde_json::from_str(msg["params"]["message"].as_str().unwrap()).unwrap();
        assert_eq!(
            inner,
            json!({ "id": 42, "method": "Runtime.runIfWaitingForDebugger" })
        );
        assert_eq!(release_worker(&json!({ "params": {} }), 1), None);
    }

    /// A local WebSocket server standing in for the inspector: it hands every
    /// client message to the test and never answers on its own.
    async fn fake_inspector() -> (
        String,
        mpsc::UnboundedReceiver<Value>,
        mpsc::UnboundedSender<Value>,
    ) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let (seen_tx, seen_rx) = mpsc::unbounded_channel();
        let (push_tx, mut push_rx) = mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let (mut sink, mut stream) = ws.split();
            loop {
                tokio::select! {
                    Some(v) = push_rx.recv() => {
                        if sink.send(Message::Text(v.to_string().into())).await.is_err() { break; }
                    }
                    m = stream.next() => match m {
                        Some(Ok(Message::Text(t))) => { let _ = seen_tx.send(serde_json::from_str(&t).unwrap()); }
                        _ => break,
                    },
                }
            }
        });
        (url, seen_rx, push_tx)
    }

    #[tokio::test]
    async fn every_attached_worker_is_released_and_a_silent_inspector_is_flagged() {
        let (url, mut seen, push) = fake_inspector().await;
        let cdp = Cdp::connect(&url).await.unwrap();
        for session in ["1", "2"] {
            push.send(json!({
                "method": "NodeWorker.attachedToWorker",
                "params": { "sessionId": session, "workerInfo": {}, "waitingForDebugger": false }
            }))
            .unwrap();
            let msg = tokio::time::timeout(Duration::from_secs(5), seen.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(msg["method"], "NodeWorker.sendMessageToWorker");
            assert_eq!(msg["params"]["sessionId"], session);
            assert!(
                msg["params"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("Runtime.runIfWaitingForDebugger")
            );
        }

        assert!(!cdp.is_unresponsive());
        let err = cdp
            .call_within(
                "Profiler.takePreciseCoverage",
                json!({}),
                Duration::from_millis(200),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("main thread is blocked"), "{err}");
        assert!(cdp.is_unresponsive());
    }
}
