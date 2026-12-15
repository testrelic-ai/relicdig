// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The Docker collectors' attach logic, against local processes behind a fake
//! engine: the "container" is a local Node or Python process with the
//! bootloader or agent listening on 127.0.0.1, and its "container paths" are
//! the paths in its own `file://` URLs, mapped back through a `PathMap`.
//! Covers attaching, per-request coverage through the map, health, and a
//! restart that moves the published ports (the relay target follows).
//!
//! Needs `node` (and Python with `coverage>=7.4` for the Python half), so it
//! runs only with `RELICDIG_E2E_DOCKER=1`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rd_collect::docker::{
    AGENT_PORT, ContainerState, DockerNodeCollector, DockerPythonCollector, Engine, INSPECT_PORT,
    PathMap, Target,
};
use rd_collect::proc::{Proc, Program};
use rd_collect::{Collector, RawBackendCoverage, StackCtx, free_port, log_tail};

const APP_PORT: u16 = 4000;

fn enabled() -> bool {
    std::env::var_os("RELICDIG_E2E_DOCKER").is_some()
}

fn agents() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../agents")
}

type Spawner = dyn Fn(u16, u16, &Path) -> Proc + Send + Sync;

/// A "container": a local process started by `spawn(agent_port, app_port, log)`.
struct Local {
    spawn: Box<Spawner>,
    log: PathBuf,
    state: Mutex<(Option<Proc>, u16, u16, u32)>,
}

impl std::fmt::Debug for Local {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Local")
    }
}

impl Local {
    fn start(spawn: Box<Spawner>, log: PathBuf) -> Arc<Local> {
        let l = Arc::new(Local {
            spawn,
            log,
            state: Mutex::new((None, 0, 0, 0)),
        });
        l.launch();
        l
    }

    /// (Re)start on fresh ports, as a restarted container may get.
    fn launch(&self) {
        let (agent, app) = (free_port().unwrap(), free_port().unwrap());
        let p = (self.spawn)(agent, app, &self.log);
        let mut s = self.state.lock().unwrap();
        s.0 = Some(p);
        s.1 = agent;
        s.2 = app;
        s.3 += 1;
    }

    fn now(&self) -> Option<ContainerState> {
        let mut s = self.state.lock().unwrap();
        let starts = s.3;
        let p = s.0.as_mut()?;
        Some(match p.exited() {
            None => ContainerState {
                running: true,
                status: "running".into(),
                exit_code: 0,
                started_at: format!("start-{starts}"),
            },
            Some(code) => ContainerState {
                running: false,
                status: "exited".into(),
                exit_code: code.parse().unwrap_or(-1),
                started_at: format!("start-{starts}"),
            },
        })
    }

    fn app_port(&self) -> u16 {
        self.state.lock().unwrap().2
    }

    async fn kill(&self) {
        let p = self.state.lock().unwrap().0.take();
        if let Some(mut p) = p {
            p.kill().await;
            self.state.lock().unwrap().0 = Some(p);
        }
    }
}

#[async_trait]
impl Engine for Local {
    async fn published(&self, _service: &str, port: u16) -> rd_collect::Result<Option<u16>> {
        let s = self.state.lock().unwrap();
        Ok(match port {
            INSPECT_PORT | AGENT_PORT => Some(s.1),
            APP_PORT => Some(s.2),
            _ => None,
        })
    }

    async fn state(&self, _service: &str) -> rd_collect::Result<Option<ContainerState>> {
        Ok(self.now())
    }

    fn state_now(&self, _service: &str) -> rd_collect::Result<Option<ContainerState>> {
        Ok(self.now())
    }

    async fn restart(&self, _service: &str) -> rd_collect::Result<()> {
        self.kill().await;
        self.launch();
        Ok(())
    }

    async fn logs(&self, _service: &str, tail: usize) -> String {
        log_tail(&self.log, tail)
    }
}

/// The container path prefix of a local folder: the path part of its
/// `file://` URL (`/C:/Users/...` on Windows).
fn url_dir(dir: &Path) -> String {
    let u = url::Url::from_directory_path(dir).unwrap();
    u.path().trim_end_matches('/').to_string()
}

fn ctx(dir: &Path, root: &Path) -> StackCtx {
    StackCtx {
        name: "api".into(),
        worker: 0,
        app_port: 0,
        cwd: dir.to_path_buf(),
        root: root.to_path_buf(),
        env: Vec::new(),
        log_path: dir.join("backend.log"),
        agents_dir: agents(),
        ready_timeout: Duration::from_secs(30),
        process: None,
        files: Default::default(),
    }
}

async fn get(port: u16, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await.unwrap();
    String::from_utf8_lossy(&buf).into_owned()
}

const NODE_SERVER: &str = r#"const http = require('node:http');

function greet(name) {
  if (name) {
    return 'hello ' + name;
  }
  return 'hello';
}

http
  .createServer((req, res) => {
    res.end(greet(req.url.slice(1)));
  })
  .listen(Number(process.env.PORT), '127.0.0.1');
"#;

#[tokio::test]
async fn node_collector_attaches_through_published_ports() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOCKER=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let dir = PathBuf::from(dir.to_string_lossy().trim_start_matches(r"\\?\"));
    let app = dir.join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("server.js"), NODE_SERVER).unwrap();
    let boot = agents().join("node").join("boot.cjs");
    let (cwd, root) = (dir.clone(), app.clone());
    let engine = Local::start(
        Box::new(move |agent, port, log| {
            let env = vec![
                (
                    "NODE_OPTIONS".to_string(),
                    rd_collect::node::node_options_require(&boot),
                ),
                ("RELICDIG_INSPECT_HOST".into(), "127.0.0.1".into()),
                ("RELICDIG_INSPECT_PORT".into(), agent.to_string()),
                ("RELICDIG_BACKEND_ROOT".into(), root.display().to_string()),
                ("PORT".into(), port.to_string()),
            ];
            let node = which::which("node").expect("node on PATH");
            Proc::spawn(
                Program::Exec {
                    program: &node,
                    args: &["app/server.js".to_string()],
                },
                &cwd,
                &env,
                log,
            )
            .unwrap()
        }),
        dir.join("backend.log"),
    );
    let mut map = PathMap::new();
    map.insert(&url_dir(&dir), dir.clone());
    let relay_to = Arc::new(AtomicU16::new(0));
    let target = Target {
        engine: engine.clone(),
        service: "api".into(),
        app_port: APP_PORT,
        map,
        app_host_port: relay_to.clone(),
    };
    let ctx = ctx(&dir, &app);
    let mut c = DockerNodeCollector::new(target);
    c.start(&ctx).await.unwrap();
    assert_eq!(relay_to.load(Ordering::SeqCst), engine.app_port());

    c.reset().await.unwrap();
    assert_eq!(
        get(engine.app_port(), "/ada").await.lines().last(),
        Some("hello ada")
    );
    let RawBackendCoverage::V8 { scripts } = c.snapshot().await.unwrap() else {
        panic!("not V8 coverage");
    };
    assert_eq!(scripts.len(), 1, "only the app's own script");
    assert_eq!(
        scripts[0].path.as_deref(),
        Some(app.join("server.js").as_path())
    );
    let greet = scripts[0]
        .functions
        .iter()
        .find(|f| f.function_name == "greet")
        .expect("greet() ran");
    assert!(greet.ranges[0].count >= 1);
    assert!(c.healthy());

    // A crash: the container stops; a restart moves the published ports.
    let before = engine.app_port();
    engine.kill().await;
    assert!(!c.healthy());
    c.stop().await.unwrap();
    c.start(&ctx).await.unwrap();
    assert_ne!(engine.app_port(), before);
    assert_eq!(relay_to.load(Ordering::SeqCst), engine.app_port());
    assert!(c.healthy());
    c.reset().await.unwrap();
    assert!(get(engine.app_port(), "/").await.ends_with("hello"));
    let RawBackendCoverage::V8 { scripts } = c.snapshot().await.unwrap() else {
        panic!("not V8 coverage");
    };
    assert_eq!(scripts.len(), 1);
    c.stop().await.unwrap();
    engine.kill().await;
}

const PY_SERVER: &str = r#"import os
from http.server import BaseHTTPRequestHandler, HTTPServer


def greet(name):
    if name:
        return "hello " + name
    return "hello"


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        body = greet(self.path.strip("/")).encode()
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

fn python() -> Option<PathBuf> {
    let name = if cfg!(windows) { "python" } else { "python3" };
    let p = which::which(name).ok()?;
    let ok = std::process::Command::new(&p)
        .args(["-c", "import coverage"])
        .status()
        .ok()?
        .success();
    ok.then_some(p)
}

#[tokio::test]
async fn python_collector_attaches_through_published_ports() {
    if !enabled() {
        eprintln!("skipped: set RELICDIG_E2E_DOCKER=1");
        return;
    }
    let Some(py) = python() else {
        eprintln!("skipped: no Python with coverage.py");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let dir = PathBuf::from(dir.to_string_lossy().trim_start_matches(r"\\?\"));
    let app = dir.join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("__init__.py"), "").unwrap();
    std::fs::write(app.join("server.py"), PY_SERVER).unwrap();
    let token = "local-test-token".to_string();
    let agent_dir = agents().join("python");
    let (cwd, root, tok) = (dir.clone(), app.clone(), token.clone());
    let engine = Local::start(
        Box::new(move |agent, port, log| {
            let env = vec![
                ("PYTHONPATH".to_string(), agent_dir.display().to_string()),
                ("RELICDIG_AGENT_HOST".into(), "127.0.0.1".into()),
                ("RELICDIG_AGENT_PORT".into(), agent.to_string()),
                ("RELICDIG_SOURCE".into(), root.display().to_string()),
                ("RELICDIG_TOKEN".into(), tok.clone()),
                ("PYTHONUNBUFFERED".into(), "1".into()),
                ("PORT".into(), port.to_string()),
            ];
            Proc::spawn(
                Program::Exec {
                    program: &py,
                    args: &["-m".to_string(), "app.server".to_string()],
                },
                &cwd,
                &env,
                log,
            )
            .unwrap()
        }),
        dir.join("backend.log"),
    );
    // coverage.py reports native paths; on Unix they are the "container" paths.
    let mut map = PathMap::new();
    let prefix = if cfg!(windows) {
        dir.display().to_string()
    } else {
        url_dir(&dir)
    };
    map.insert(&prefix, dir.clone());
    let relay_to = Arc::new(AtomicU16::new(0));
    let target = Target {
        engine: engine.clone(),
        service: "api".into(),
        app_port: APP_PORT,
        map,
        app_host_port: relay_to.clone(),
    };
    let ctx = ctx(&dir, &app);
    let mut c = DockerPythonCollector::new(target, token);
    c.start(&ctx).await.unwrap();
    assert_eq!(relay_to.load(Ordering::SeqCst), engine.app_port());
    c.reset().await.unwrap();
    assert!(get(engine.app_port(), "/ada").await.ends_with("hello ada"));
    if cfg!(windows) {
        // Windows paths are not POSIX container paths; the Docker path map is
        // exercised on Linux and macOS.
        c.stop().await.unwrap();
        engine.kill().await;
        return;
    }
    let RawBackendCoverage::Lines { files } = c.snapshot().await.unwrap() else {
        panic!("not line coverage");
    };
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(files[0].path, app.join("server.py"));
    assert!(files[0].executed.contains(&7), "{:?}", files[0].executed);
    assert!(c.healthy());
    engine.kill().await;
    assert!(!c.healthy());
    c.stop().await.unwrap();
    c.start(&ctx).await.unwrap();
    assert_eq!(relay_to.load(Ordering::SeqCst), engine.app_port());
    c.stop().await.unwrap();
    engine.kill().await;
}
