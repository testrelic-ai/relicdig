// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! A Node backend with worker threads, under the Node collector. Workers
//! inherit `--inspect-brk` from the main thread; unless the collector lets
//! them run, they never start, and `process.report.getReport()` (which waits
//! for every live worker) blocks the backend and its inspector for good.
//! Needs Node, so it runs only with `RELICDIG_E2E=1`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rd_collect::{Collector, Launch, NodeCollector, RawBackendCoverage, StackCtx, free_port};

/// A resident worker started at boot that stays alive (as a log transport
/// does), a worker per request that starts a nested one, a count of the
/// workers that have not exited yet, and a handler that calls
/// `process.report.getReport()` while the resident worker is alive.
const SERVER: &str = r#"'use strict';
const http = require('node:http');
const path = require('node:path');
const { Worker } = require('node:worker_threads');

const file = path.join(__dirname, 'worker.js');
let live = 0;
const track = (w) => {
  live += 1;
  w.once('exit', () => { live -= 1; });
  return w;
};
const resident = track(new Worker(file, { workerData: { resident: true } }));
const echo = (m) => new Promise((resolve) => {
  resident.once('message', resolve);
  resident.postMessage(m);
});
const nested = () => new Promise((resolve) => {
  track(new Worker(file, { workerData: { nested: true } })).once('message', resolve);
});

http.createServer(async (req, res) => {
  if (req.url === '/resident') res.end(`resident ${await echo('ping')}`);
  else if (req.url === '/nested') res.end(`nested ${await nested()}`);
  else if (req.url === '/live') res.end(`live ${live}`);
  else if (req.url === '/report') res.end(`report ${process.report.getReport().header.nodejsVersion}`);
  else res.end('ok');
}).listen(Number(process.env.PORT), '127.0.0.1');
"#;

const WORKER: &str = r#"'use strict';
const { parentPort, workerData, Worker } = require('node:worker_threads');

if (workerData.resident) {
  parentPort.on('message', (m) => parentPort.postMessage(`${m}+pong`));
} else if (workerData.nested) {
  new Worker(__filename, { workerData: {} }).once('message', (m) => parentPort.postMessage(`outer+${m}`));
} else {
  parentPort.postMessage('leaf');
}
"#;

fn enabled() -> bool {
    std::env::var_os("RELICDIG_E2E").is_some()
}

fn agents() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../agents")
}

/// GET a path; a backend that does not answer in 20 s is blocked.
async fn get(port: u16, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let ask = async {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        s.write_all(
            format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    };
    tokio::time::timeout(Duration::from_secs(20), ask)
        .await
        .unwrap_or_else(|_| panic!("GET {path}: no answer in 20 s, the backend is blocked"))
}

async fn workers_run_and_coverage_keeps_working(launch: impl FnOnce(&Path) -> Launch) {
    // Under target/, not the system temp folder: its path is the one Node
    // reports (no /var symlink on macOS, no 8.3 names on Windows).
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let app = dir.path().to_path_buf();
    std::fs::write(app.join("server.js"), SERVER).unwrap();
    std::fs::write(app.join("worker.js"), WORKER).unwrap();
    let port = free_port().unwrap();
    let ctx = StackCtx {
        name: "api".into(),
        worker: 0,
        app_port: port,
        cwd: app.clone(),
        root: app.clone(),
        env: Vec::new(),
        log_path: app.join("app.log"),
        agents_dir: agents(),
        ready_timeout: Duration::from_secs(30),
    };
    let mut c = NodeCollector::new(launch(&app));
    c.start(&ctx).await.unwrap_or_else(|e| panic!("{e}"));

    c.reset().await.unwrap();
    let resident = get(port, "/resident").await;
    assert!(resident.ends_with("resident ping+pong"), "{resident}");
    for _ in 0..3 {
        let nested = get(port, "/nested").await;
        assert!(nested.ends_with("nested outer+leaf"), "{nested}");
    }
    // Workers that finish also exit: the collector's session does not hold
    // them. Only the resident one is left.
    let started = Instant::now();
    loop {
        let live = get(port, "/live").await;
        if live.ends_with("live 1") {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "finished workers did not exit: {live}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let report = get(port, "/report").await;
    assert!(report.contains("report v"), "{report}");
    // The inspector still answers after getReport().
    let RawBackendCoverage::V8 { scripts } = c.snapshot().await.unwrap() else {
        panic!("expected V8 coverage")
    };
    assert!(
        scripts.iter().any(|s| s.url.ends_with("server.js")),
        "server.js measured: {:?}",
        scripts.iter().map(|s| &s.url).collect::<Vec<_>>()
    );
    assert!(c.healthy());
    c.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workers_run_under_inspect_brk() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E=1");
        return;
    }
    workers_run_and_coverage_keeps_working(|app| Launch::Entry(app.join("server.js"))).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workers_run_under_the_bootloader() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E=1");
        return;
    }
    // The bootloader path goes into NODE_OPTIONS with its backslashes, which
    // Node reads as escapes, so a `start:` backend cannot load it on Windows yet.
    if cfg!(windows) {
        eprintln!("skipped on Windows: the bootloader path in NODE_OPTIONS is not escaped yet");
        return;
    }
    workers_run_and_coverage_keeps_working(|_| Launch::Start("node server.js".into())).await;
}
