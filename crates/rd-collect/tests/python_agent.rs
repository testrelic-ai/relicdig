// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Runs small Python apps under the Python collector and its agent: per
//! request lines, reset, the token, which process opens the control API, and a
//! missing coverage.py. Needs Python with `coverage>=7.4` on PATH, so it runs
//! only with `RELICDIG_E2E_PYTHON=1`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rd_collect::{
    CollectError, Collector, LineHits, PythonCollector, RawBackendCoverage, StackCtx, free_port,
};

const SERVER: &str = r#"import json
import os
from http.server import BaseHTTPRequestHandler, HTTPServer


def greet(name):
    if name:
        return "hello " + name
    return "hello"


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps({"msg": greet(self.path.strip("/"))}).encode()
        self.send_response(200)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def main():
    HTTPServer(("127.0.0.1", int(os.environ["PORT"])), Handler).serve_forever()


if __name__ == "__main__":
    main()
"#;

/// Like uvicorn's reloader: the parent never imports the app, its child does.
const SPAWNS: &str = r#"import subprocess
import sys

sys.exit(subprocess.call([sys.executable, "-m", "app.server"]))
"#;

/// Like gunicorn: the parent forks a worker, which imports the app.
const FORKS: &str = r#"import os

pid = os.fork()
if pid == 0:
    import app.server

    app.server.main()
else:
    os.waitpid(pid, 0)
"#;

fn enabled() -> bool {
    std::env::var_os("RELICDIG_E2E_PYTHON").is_some()
}

fn agents() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../agents")
}

fn python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

/// A project folder with `app/server.py` (the backend root is `app`).
fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("__init__.py"), "").unwrap();
    std::fs::write(app.join("server.py"), SERVER).unwrap();
    std::fs::write(dir.path().join("spawns.py"), SPAWNS).unwrap();
    std::fs::write(dir.path().join("forks.py"), FORKS).unwrap();
    dir
}

fn ctx(dir: &Path, env: Vec<(String, String)>) -> StackCtx {
    StackCtx {
        name: "api".into(),
        worker: 0,
        app_port: free_port().unwrap(),
        cwd: dir.to_path_buf(),
        root: dir.join("app"),
        env: [vec![("PYTHONDONTWRITEBYTECODE".into(), "1".into())], env].concat(),
        log_path: dir.join("backend.log"),
        agents_dir: agents(),
        ready_timeout: Duration::from_secs(60),
    }
}

async fn request(port: u16, head: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    s.write_all(format!("{head}\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    out
}

/// Executed lines of `app/server.py`.
async fn server_lines(c: &mut PythonCollector) -> Vec<u32> {
    let RawBackendCoverage::Lines { files } = c.snapshot().await.unwrap() else {
        panic!("not line coverage");
    };
    let files: Vec<LineHits> = files
        .into_iter()
        .filter(|f| f.path.ends_with("server.py"))
        .collect();
    assert!(files.len() <= 1, "{files:?}");
    files
        .first()
        .map(|f| {
            assert!(f.path.is_absolute());
            f.executed.clone()
        })
        .unwrap_or_default()
}

/// 1-based line of the first line containing `needle`.
fn line(needle: &str) -> u32 {
    SERVER.lines().position(|l| l.contains(needle)).unwrap() as u32 + 1
}

/// Requests and resets measure exactly what each request ran.
async fn check_requests(c: &mut PythonCollector, ctx: &StackCtx) {
    let named = line("return \"hello \" + name");
    let plain = line("return \"hello\"");
    // Start-up (imports, module-level code) was dropped once the app was ready.
    assert_eq!(server_lines(c).await, Vec::<u32>::new());

    assert!(
        request(ctx.app_port, "GET /bob HTTP/1.1")
            .await
            .contains("hello bob")
    );
    let ran = server_lines(c).await;
    assert!(ran.contains(&named) && !ran.contains(&plain), "{ran:?}");

    c.reset().await.unwrap();
    assert_eq!(server_lines(c).await, Vec::<u32>::new());
    request(ctx.app_port, "GET / HTTP/1.1").await;
    let ran = server_lines(c).await;
    assert!(ran.contains(&plain) && !ran.contains(&named), "{ran:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn measures_each_request_and_needs_the_token() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_PYTHON=1");
        return;
    }
    let dir = project();
    let ctx = ctx(dir.path(), Vec::new());
    let mut c = PythonCollector::new(format!("{} -m app.server", python()));
    c.start(&ctx).await.unwrap();
    check_requests(&mut c, &ctx).await;

    let port = c.agent_port();
    let no_token = request(port, "GET /health HTTP/1.1").await;
    assert!(no_token.starts_with("HTTP/1.0 401"), "{no_token}");
    let wrong = request(port, "POST /reset HTTP/1.1\r\nx-relicdig-token: nope").await;
    assert!(wrong.starts_with("HTTP/1.0 401"), "{wrong}");

    assert!(c.healthy());
    c.stop().await.unwrap();
    assert!(!c.healthy());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_process_that_imports_the_app_is_measured() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_PYTHON=1");
        return;
    }
    let dir = project();
    let ctx = ctx(dir.path(), Vec::new());
    let mut c = PythonCollector::new(format!("{} spawns.py", python()));
    c.start(&ctx).await.unwrap();
    check_requests(&mut c, &ctx).await;
    c.stop().await.unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_forked_worker_is_measured() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_PYTHON=1");
        return;
    }
    let dir = project();
    let ctx = ctx(dir.path(), Vec::new());
    let mut c = PythonCollector::new(format!("{} forks.py", python()));
    c.start(&ctx).await.unwrap();
    check_requests(&mut c, &ctx).await;
    c.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_coverage_is_a_missing_requirement() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_PYTHON=1");
        return;
    }
    let dir = project();
    let fake = dir.path().join("old");
    std::fs::create_dir_all(fake.join("coverage")).unwrap();
    std::fs::write(
        fake.join("coverage").join("__init__.py"),
        "version_info = (6, 5, 0, \"final\", 0)\n__version__ = \"6.5.0\"\n",
    )
    .unwrap();
    let ctx = ctx(
        dir.path(),
        vec![("PYTHONPATH".into(), fake.display().to_string())],
    );
    let mut c = PythonCollector::new(format!("{} -m app.server", python()));
    match c.start(&ctx).await {
        Err(CollectError::Requirement(m)) => {
            assert!(
                m.contains("coverage>=7.4") && m.contains("found 6.5.0"),
                "{m}"
            );
        }
        other => panic!("{other:?}"),
    }
    c.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_root_launcher_leaves_the_agent_for_the_server() {
    if !enabled() {
        return;
    }
    let dir = project();
    std::fs::write(
        dir.path().join("app/launcher.py"),
        format!("import time\ntime.sleep(0.5)\n{SPAWNS}"),
    )
    .unwrap();
    let ctx = ctx(dir.path(), Vec::new());
    let mut c = PythonCollector::new(format!("{} -m app.launcher", python()));
    c.start(&ctx).await.unwrap();
    check_requests(&mut c, &ctx).await;
    c.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shadowed_sitecustomize_is_registered_and_runs_once() {
    if !enabled() {
        return;
    }
    let dir = project();
    std::fs::write(
        dir.path().join("sitecustomize.py"),
        r#"from typing import get_type_hints
class Settings:
    fallback: 'Settings'
assert get_type_hints(Settings)['fallback'] is Settings
with open('hook-count', 'a') as marker:
    marker.write('x')
"#,
    )
    .unwrap();
    let ctx = ctx(
        dir.path(),
        vec![("PYTHONPATH".into(), dir.path().display().to_string())],
    );
    let mut c = PythonCollector::new(format!("{} -m app.server", python()));
    c.start(&ctx).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("hook-count")).unwrap(),
        "x"
    );
    c.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_line_positions_are_scoped_to_the_request() {
    if !enabled() {
        return;
    }
    let dir = project();
    let shared = "def one(): return 42\ndef factory():\n    return lambda: 17\ndef choose(ok):\n    if ok: return 23\n    return 0\n";
    std::fs::write(dir.path().join("app/shared.py"), shared).unwrap();
    // A normal import accepts this bytecode even though it has no columns.
    // The collector must still distinguish bodies sharing a source line.
    assert!(
        std::process::Command::new(python())
            .current_dir(dir.path())
            .env_remove("PYTHONPYCACHEPREFIX")
            .args(["-X", "no_debug_ranges", "-m", "py_compile", "app/shared.py"])
            .status()
            .unwrap()
            .success()
    );
    let server = SERVER.replace(
        "def greet(name):",
        r#"def greet(name):
    global stored
    from app import shared
    if name == 'create':
        stored = shared.factory()
        assert shared.choose(False) == 0
    else:
        assert stored() == 17 and shared.one() == 42 and shared.choose(True) == 23"#,
    );
    std::fs::write(dir.path().join("app/server.py"), server).unwrap();
    let ctx = ctx(dir.path(), Vec::new());
    let mut c = PythonCollector::new(format!("{} -m app.server", python()));
    c.start(&ctx).await.unwrap();
    for action in ["create", "call", "call"] {
        c.reset().await.unwrap();
        let response = request(ctx.app_port, &format!("GET /{action} HTTP/1.1")).await;
        assert!(response.contains("200 OK"), "{response}");
        let RawBackendCoverage::Lines { files } = c.snapshot().await.unwrap() else {
            panic!("not line coverage");
        };
        let file = files
            .iter()
            .find(|f| f.path.ends_with("shared.py"))
            .unwrap();
        let points = file.positions.as_ref().unwrap();
        for literal in ["42", "17", "23"] {
            let offset = shared.find(literal).unwrap();
            assert_eq!(
                points.iter().any(|p| (offset..offset + 2).contains(p)),
                action == "call",
                "{action} {literal} {points:?}"
            );
        }
        assert_eq!(
            points.contains(&shared.find("lambda").unwrap()),
            action == "create"
        );
    }
    c.stop().await.unwrap();
}

// Exercise a real TCP server even if the OS or Python build cannot
// tell us whether the bound socket is listening.
async fn check_portable_listener(setup: &str) {
    let dir = project();
    // Keep server.py unchanged so check_requests verifies its original line numbers.
    std::fs::write(
        dir.path().join("portable.py"),
        format!("{setup}\nfrom app.server import main\nmain()\n"),
    )
    .unwrap();
    let ctx = ctx(dir.path(), Vec::new());
    let mut c = PythonCollector::new(format!("{} -m portable", python()));
    c.start(&ctx).await.unwrap();
    check_requests(&mut c, &ctx).await;
    c.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn absent_acceptconn_does_not_hide_the_server() {
    if enabled() {
        check_portable_listener(
            "import socket\nif hasattr(socket, 'SO_ACCEPTCONN'): del socket.SO_ACCEPTCONN",
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsupported_acceptconn_does_not_hide_the_server() {
    if !enabled() {
        return;
    }
    let setup = r#"import errno
import socket

class PortableSocket(socket.socket):
    def getsockopt(self, level, option, *args):
        if level == socket.SOL_SOCKET and option == getattr(socket, "SO_ACCEPTCONN", None):
            raise OSError(errno.ENOPROTOOPT, "Protocol not available")
        return super().getsockopt(level, option, *args)

socket.socket = PortableSocket
"#;
    check_portable_listener(setup).await;
}
