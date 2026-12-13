// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! A tiny local HTTP server that plays a model provider, for tests. Each
//! connection gets the next scripted reply (the last one repeats) and every
//! request is recorded.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

/// A request the server received.
#[derive(Debug, Clone)]
pub struct Recorded {
    /// The client address, e.g. `127.0.0.1:53000`.
    pub peer: String,
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Recorded {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

/// A scripted reply.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

fn pieces(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars.chunks(37).map(|c| c.iter().collect()).collect()
}

impl Reply {
    pub fn json(status: u16, body: Value) -> Reply {
        Reply {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            body: body.to_string(),
        }
    }

    /// An OpenAI Chat Completions stream that answers `text`.
    pub fn openai_stream(text: &str) -> Reply {
        let mut b = String::new();
        let chunk = |delta: Value, finish: Value| {
            json!({ "id": "chatcmpl-mock", "object": "chat.completion.chunk", "model": "mock-model",
                    "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] })
        };
        b.push_str(&format!(
            "data: {}\n\n",
            chunk(json!({ "role": "assistant", "content": "" }), Value::Null)
        ));
        for p in pieces(text) {
            b.push_str(&format!(
                "data: {}\n\n",
                chunk(json!({ "content": p }), Value::Null)
            ));
        }
        b.push_str(&format!("data: {}\n\n", chunk(json!({}), json!("stop"))));
        b.push_str(&format!(
            "data: {}\n\n",
            json!({ "id": "chatcmpl-mock", "choices": [], "usage": { "prompt_tokens": 6214, "completion_tokens": 3087, "total_tokens": 9301 } })
        ));
        b.push_str("data: [DONE]\n\n");
        Reply {
            status: 200,
            headers: vec![
                ("content-type".into(), "text/event-stream".into()),
                ("x-request-id".into(), "req_mock_1".into()),
            ],
            body: b,
        }
    }

    /// An Anthropic Messages stream (a thinking block, then `text`).
    pub fn anthropic_stream(text: &str) -> Reply {
        let mut b = String::new();
        let mut ev = |name: &str, data: Value| {
            b.push_str(&format!("event: {name}\ndata: {data}\n\n"));
        };
        ev(
            "message_start",
            json!({ "type": "message_start", "message": { "id": "msg_mock", "type": "message", "role": "assistant",
                "model": "claude-opus-5-5", "content": [], "usage": { "input_tokens": 5120, "output_tokens": 1 } } }),
        );
        ev(
            "content_block_start",
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "" } }),
        );
        ev(
            "content_block_delta",
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "" } }),
        );
        ev(
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": 0 }),
        );
        ev("ping", json!({ "type": "ping" }));
        ev(
            "content_block_start",
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } }),
        );
        for p in pieces(text) {
            ev(
                "content_block_delta",
                json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": p } }),
            );
        }
        ev(
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": 1 }),
        );
        ev(
            "message_delta",
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 2048 } }),
        );
        ev("message_stop", json!({ "type": "message_stop" }));
        Reply {
            status: 200,
            headers: vec![
                ("content-type".into(), "text/event-stream".into()),
                ("request-id".into(), "req_mock_2".into()),
            ],
            body: b,
        }
    }
}

/// The server. It runs until the process ends.
pub struct MockServer {
    /// e.g. `http://127.0.0.1:53123`.
    pub url: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

impl MockServer {
    pub fn start(replies: Vec<Reply>) -> MockServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local port");
        let url = format!("http://{}", listener.local_addr().expect("local addr"));
        let requests: Arc<Mutex<Vec<Recorded>>> = Arc::default();
        let rec = requests.clone();
        std::thread::spawn(move || {
            let mut i = 0usize;
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let peer = stream
                    .peer_addr()
                    .map(|a| a.to_string())
                    .unwrap_or_default();
                let mut reader = BufReader::new(match stream.try_clone() {
                    Ok(s) => s,
                    Err(_) => continue,
                });
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap_or_default().to_string();
                let path = parts.next().unwrap_or_default().to_string();
                let mut headers = Vec::new();
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 {
                        break;
                    }
                    let h = h.trim_end();
                    if h.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        let (k, v) = (k.trim().to_string(), v.trim().to_string());
                        if k.eq_ignore_ascii_case("content-length") {
                            len = v.parse().unwrap_or(0);
                        }
                        headers.push((k, v));
                    }
                }
                let mut body = vec![0u8; len];
                let _ = reader.read_exact(&mut body);
                if let Ok(mut r) = rec.lock() {
                    r.push(Recorded {
                        peer,
                        method,
                        path,
                        headers,
                        body: String::from_utf8_lossy(&body).into_owned(),
                    });
                }
                let reply = &replies[i.min(replies.len() - 1)];
                i += 1;
                let mut head = format!(
                    "HTTP/1.1 {} Mock\r\ncontent-length: {}\r\nconnection: close\r\n",
                    reply.status,
                    reply.body.len()
                );
                for (k, v) in &reply.headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("\r\n");
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(reply.body.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
        });
        MockServer { url, requests }
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().map(|r| r.clone()).unwrap_or_default()
    }
}
