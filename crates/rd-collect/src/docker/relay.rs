// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! A loopback TCP relay in front of a published container port.
//!
//! Compose publishes `127.0.0.1::<port>` on a random host port, and a
//! container that restarts after a crash may get a different one. The gateway
//! is configured once per stack, so it talks to this relay, whose port never
//! changes; the collector points the relay at the current host port.

use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

use tokio::net::{TcpListener, TcpStream};

#[derive(Debug)]
pub struct Relay {
    /// The relay's own port on 127.0.0.1.
    pub port: u16,
    /// Host port connections are forwarded to (0: refuse them).
    pub target: Arc<AtomicU16>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Relay {
    pub async fn start(target: Arc<AtomicU16>) -> std::io::Result<Relay> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let to = target.clone();
        let task = tokio::spawn(async move {
            while let Ok((mut inbound, _)) = listener.accept().await {
                let dest = to.load(Ordering::SeqCst);
                if dest == 0 {
                    continue;
                }
                tokio::spawn(async move {
                    if let Ok(mut outbound) = TcpStream::connect(("127.0.0.1", dest)).await {
                        let _ = inbound.set_nodelay(true);
                        let _ = outbound.set_nodelay(true);
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                    }
                });
            }
        });
        Ok(Relay { port, target, task })
    }
}
