// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Next.js's HMR WebSocket (`/_next/hmr`). Under `next dev` with Turbopack
//! the code of an edited module reaches the page in a text message
//!
//! ```json
//! {"type":"turbopack-message","data":[{"resource":{…},"type":"partial",
//!   "instruction":{"type":"ChunkListUpdate","merged":[{"type":"EcmascriptMergedUpdate",
//!     "entries":{"<module id>":{"code":"((__turbopack_context__) => {…})","url":"…","map":"<index map JSON>"}},
//!     "chunks":{…}}]}}],"hmrVersion":"1"}
//! ```
//!
//! and the page `eval`s each entry's `code`. The gateway relays the browser's
//! frames as they are, reads the frames the dev server sends, gives each
//! module of ours counters through its map (like an `eval` module: its own
//! registry slot, no prelude) and sends the message on in one new frame.
//! Other messages, binary ones and control frames go on byte for byte; so
//! does a message that cannot be read or rewritten (counted in
//! `hmr_errors`). The upgrade request goes up without
//! `Sec-WebSocket-Extensions`, so frames are never compressed.

use std::sync::Arc;

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::frontend::{fill, reserve, with_map};
use crate::{Inner, ProxyConfig};

/// Largest message held to be rewritten (64 MiB); a larger one goes on as it is.
const MAX_MESSAGE: u64 = 64 << 20;

/// For Next.js's HMR socket path (`<prefix>/_next/hmr`, or `/_next/webpack-hmr`
/// before Next.js 15), the URL path an update's module `url` is relative to:
/// `<prefix>/_next/`.
pub(crate) fn chunk_base(path: &str) -> Option<String> {
    ["hmr", "webpack-hmr"].iter().find_map(|end| {
        let base = path.strip_suffix(end)?;
        base.ends_with("/_next/").then(|| base.to_string())
    })
}

/// Relay one HMR socket until both sides are done.
pub(crate) async fn relay<C, U>(inner: Arc<Inner>, base: String, client: C, upstream: U)
where
    C: AsyncRead + AsyncWrite + Unpin,
    U: AsyncRead + AsyncWrite + Unpin,
{
    let (mut client_read, client_write) = tokio::io::split(client);
    let (upstream_read, mut upstream_write) = tokio::io::split(upstream);
    let up = async {
        let _ = tokio::io::copy(&mut client_read, &mut upstream_write).await;
        let _ = upstream_write.shutdown().await;
    };
    let down = async {
        if let Err(e) = to_client(&inner, &base, upstream_read, client_write).await {
            tracing::debug!(error = %e, "HMR socket closed");
        }
    };
    tokio::join!(up, down);
}

/// One frame's header.
struct Frame {
    fin: bool,
    /// RSV1-3: set only by an extension (compression).
    rsv: u8,
    opcode: u8,
    mask: Option<[u8; 4]>,
    len: u64,
    /// The header bytes as received.
    raw: Vec<u8>,
}

/// The next frame header, or None at the end of the stream.
async fn read_header<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Option<Frame>> {
    let mut head = [0u8; 2];
    match r.read_exact(&mut head).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let mut raw = head.to_vec();
    let len = match head[1] & 0x7f {
        126 => {
            let mut b = [0u8; 2];
            r.read_exact(&mut b).await?;
            raw.extend_from_slice(&b);
            u64::from(u16::from_be_bytes(b))
        }
        127 => {
            let mut b = [0u8; 8];
            r.read_exact(&mut b).await?;
            raw.extend_from_slice(&b);
            u64::from_be_bytes(b)
        }
        n => u64::from(n),
    };
    let mask = if head[1] & 0x80 != 0 {
        let mut m = [0u8; 4];
        r.read_exact(&mut m).await?;
        raw.extend_from_slice(&m);
        Some(m)
    } else {
        None
    };
    Ok(Some(Frame {
        fin: head[0] & 0x80 != 0,
        rsv: head[0] & 0x70,
        opcode: head[0] & 0x0f,
        mask,
        len,
        raw,
    }))
}

/// Send a frame on as it came: its header, then its payload streamed.
async fn forward<R, W>(r: &mut R, w: &mut W, f: &Frame) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    w.write_all(&f.raw).await?;
    let copied = tokio::io::copy(&mut r.take(f.len), w).await?;
    if copied < f.len {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

/// An unmasked final text frame.
fn text_frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 10);
    out.push(0x81);
    match payload.len() {
        n if n < 126 => out.push(n as u8),
        n if n <= 0xffff => {
            out.push(126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(payload);
    out
}

/// A data message being received.
struct Message {
    /// Held back to be read: a text message, not compressed, not too large.
    held: bool,
    /// Its frames as received (while held).
    raw: Vec<u8>,
    /// Its payload, unmasked (while held).
    payload: Vec<u8>,
}

/// Relay the dev server's frames to the browser.
async fn to_client<R, W>(
    inner: &Arc<Inner>,
    base: &str,
    upstream: R,
    mut client: W,
) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut up = BufReader::new(upstream);
    let mut msg: Option<Message> = None;
    while let Some(f) = read_header(&mut up).await? {
        if f.opcode & 0x08 != 0 {
            // Close, ping and pong may come between a message's frames.
            forward(&mut up, &mut client, &f).await?;
            client.flush().await?;
            continue;
        }
        if f.opcode != 0 {
            // A new message; one left unfinished goes on as it came.
            if let Some(m) = msg.take().filter(|m| m.held) {
                client.write_all(&m.raw).await?;
            }
            msg = Some(Message {
                held: f.opcode == 1,
                raw: Vec::new(),
                payload: Vec::new(),
            });
        }
        let Some(m) = msg.as_mut() else {
            // A continuation of nothing: not ours to judge.
            forward(&mut up, &mut client, &f).await?;
            continue;
        };
        let room = MAX_MESSAGE.saturating_sub(m.payload.len() as u64);
        if m.held && (f.rsv != 0 || f.len > room) {
            // Compressed or too large: what was held goes on, then the rest as it comes.
            client.write_all(&std::mem::take(&mut m.raw)).await?;
            m.payload = Vec::new();
            m.held = false;
        }
        if m.held {
            let mut data = vec![0u8; f.len as usize];
            up.read_exact(&mut data).await?;
            m.raw.extend_from_slice(&f.raw);
            m.raw.extend_from_slice(&data);
            if let Some(k) = f.mask {
                for (i, b) in data.iter_mut().enumerate() {
                    *b ^= k[i % 4];
                }
            }
            m.payload.extend_from_slice(&data);
        } else {
            forward(&mut up, &mut client, &f).await?;
        }
        if f.fin {
            if let Some(m) = msg.take().filter(|m| m.held) {
                match rewrite(inner, base, m.payload).await {
                    Some(p) => client.write_all(&text_frame(&p)).await?,
                    None => client.write_all(&m.raw).await?,
                }
            }
        }
        client.flush().await?;
    }
    if let Some(m) = msg.take().filter(|m| m.held) {
        client.write_all(&m.raw).await?;
    }
    client.shutdown().await
}

/// The message with counters in its modules, or None to send it on as it came.
async fn rewrite(inner: &Arc<Inner>, base: &str, payload: Vec<u8>) -> Option<Vec<u8>> {
    // Only Turbopack's update messages carry code.
    let marker: &[u8] = b"\"turbopack-message\"";
    if !payload.windows(marker.len()).any(|w| w == marker) {
        return None;
    }
    let job = {
        let (inner, base) = (inner.clone(), base.to_string());
        tokio::task::spawn_blocking(move || {
            let cfg = inner.cfg.proxy.as_ref()?;
            Some(rewrite_update(&inner, cfg, &base, &payload))
        })
    };
    match job.await {
        Ok(Some(out)) => out,
        _ => {
            inner.count(|s| s.hmr_errors += 1);
            None
        }
    }
}

/// Counters in the modules of a Turbopack update message. None when it is
/// not one or has no module of ours.
pub(crate) fn rewrite_update(
    inner: &Inner,
    cfg: &ProxyConfig,
    base: &str,
    payload: &[u8],
) -> Option<Vec<u8>> {
    let Ok(mut msg) = serde_json::from_slice::<Value>(payload) else {
        inner.count(|s| s.hmr_errors += 1);
        return None;
    };
    if msg.get("type").and_then(Value::as_str) != Some("turbopack-message") {
        return None;
    }
    inner.count(|s| s.hmr_updates += 1);
    let mut done = 0u64;
    // `get_mut` only: indexing a JSON object mutably would add missing keys.
    let updates = msg.get_mut("data").and_then(Value::as_array_mut);
    for update in updates.into_iter().flatten() {
        let merged = update
            .get_mut("instruction")
            .and_then(|i| i.get_mut("merged"))
            .and_then(Value::as_array_mut);
        for m in merged.into_iter().flatten() {
            let entries = m.get_mut("entries").and_then(Value::as_object_mut);
            for entry in entries.into_iter().flat_map(|e| e.values_mut()) {
                if module(inner, cfg, base, entry) {
                    done += 1;
                }
            }
        }
    }
    if done == 0 {
        return None;
    }
    match serde_json::to_vec(&msg) {
        Ok(out) => {
            tracing::debug!(modules = done, "Turbopack update: counters added");
            inner.count(|s| s.hmr_modules += done);
            Some(out)
        }
        Err(_) => {
            inner.count(|s| s.hmr_errors += 1);
            None
        }
    }
}

/// Counters in one `{code, url, map}` entry, through its map. False when it
/// has none of ours (library code, no map, no block mapped).
fn module(inner: &Inner, cfg: &ProxyConfig, base: &str, entry: &mut Value) -> bool {
    let (Some(code), Some(map)) = (
        entry.get("code").and_then(Value::as_str),
        entry.get("map").and_then(Value::as_str),
    ) else {
        return false;
    };
    let url = entry.get("url").and_then(Value::as_str).unwrap_or_default();
    // `static/chunks/x.js?id=[project]/node_modules/…`: library code.
    if url.contains("node_modules") || !cfg.sourcemaps {
        return false;
    }
    let path = format!("{base}{}", url.split(['?', '#']).next().unwrap_or_default());
    let Some(map) = rd_srcmap::SourceMap::parse(map.as_bytes()) else {
        return false;
    };
    let Some(idx) = reserve(inner) else {
        return false;
    };
    let Ok(done) = with_map(inner, cfg, &path, code, &map, &path, idx, None) else {
        return false;
    };
    fill(inner, idx, done.ids);
    let map = done
        .map
        .and_then(|m| serde_json::to_string(&m).ok())
        .map_or(Value::Null, Value::String);
    if let Some(o) = entry.as_object_mut() {
        o.insert("code".into(), Value::String(done.text));
        // The old map no longer fits the code; with `keep_devtools_maps`, the moved one.
        o.insert("map".into(), map);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmr_socket_paths() {
        assert_eq!(chunk_base("/_next/hmr").as_deref(), Some("/_next/"));
        assert_eq!(
            chunk_base("/shop/_next/hmr").as_deref(),
            Some("/shop/_next/")
        );
        assert_eq!(chunk_base("/_next/webpack-hmr").as_deref(), Some("/_next/"));
        assert_eq!(chunk_base("/hmr"), None);
        assert_eq!(chunk_base("/_next/static/hmr"), None);
        assert_eq!(chunk_base("/x_next/hmr"), None);
    }

    #[test]
    fn text_frames_use_the_right_length_form() {
        assert_eq!(text_frame(b"hi"), vec![0x81, 2, b'h', b'i']);
        let mid = text_frame(&[b'a'; 300]);
        assert_eq!(&mid[..4], &[0x81, 126, 1, 44]);
        assert_eq!(mid.len(), 304);
        let big = text_frame(&vec![b'a'; 70_000]);
        assert_eq!(&big[..2], &[0x81, 127]);
        assert_eq!(u64::from_be_bytes(big[2..10].try_into().unwrap()), 70_000);
    }
}
