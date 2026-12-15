// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The gateway: the only thing the browser talks to.
//!
//! It serves static files (serve mode) or fronts a dev server (proxy mode),
//! puts a counter call at the top of every block in the JavaScript it serves
//! (mapped back to the original files through source maps in proxy mode),
//! collects block hits on a private per-run endpoint, forwards backend routes
//! with a per-test `traceparent`, records those requests and tracks idleness
//! for the settle window.

pub mod csp;
mod frontend;
mod hmr;
pub mod instrument;
mod proxy;
mod serve;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as AxPath, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, post};
use bytes::Bytes;
use rd_model::RequestRecord;
use rd_scan::ScannedFile;
use tokio::sync::{mpsc, oneshot};

/// Private prefix for gateway endpoints; the nonce follows it.
pub const PRIVATE_PREFIX: &str = "/__relicdig";

#[derive(thiserror::Error, Debug)]
pub enum GatewayError {
    #[error("cannot bind the gateway on {addr}: {source}")]
    Bind {
        addr: SocketAddr,
        #[source]
        source: std::io::Error,
    },
    #[error("frontend.proxy.upstream {0}")]
    Upstream(String),
}

/// Static frontend served in serve mode.
#[derive(Debug, Clone)]
pub struct ServeConfig {
    /// Folder whose files are served.
    pub dir: PathBuf,
    pub index: String,
    /// Source name and folder, for block IDs that match the scanner's.
    pub source: String,
    pub source_dir: PathBuf,
    /// Only JavaScript under this folder (`frontend.root`) gets counters.
    pub root: PathBuf,
}

/// A dev or preview server fronted in proxy mode.
#[derive(Debug, Clone, Default)]
pub struct ProxyConfig {
    /// `http://host:port` of the dev server.
    pub upstream: String,
    /// Source name and folder, for block IDs that match the scanner's.
    pub source: String,
    pub source_dir: PathBuf,
    /// `frontend.root`: only code that maps here gets counters.
    pub root: PathBuf,
    /// Map generated JavaScript back through its source map.
    pub sourcemaps: bool,
    /// Rewrite the source map instead of dropping it (slower).
    pub keep_devtools_maps: bool,
    /// The scanned files under the root.
    pub originals: Arc<Originals>,
    /// `frontend.docker.path_map`: container folder → folder on this machine,
    /// for source paths a dev server in a container writes into its maps.
    pub path_map: Vec<(String, PathBuf)>,
    /// The backend that is this dev server (`frontend.proxy.backend`). Its
    /// requests then count as in flight for the settle window, and those that
    /// are not GET/HEAD or match its routes are recorded under its name.
    pub linked_backend: Option<String>,
}

/// One scanned frontend file and its text.
#[derive(Debug)]
pub struct Original {
    pub file: ScannedFile,
    pub text: String,
    /// Byte offset where each line starts.
    pub starts: Vec<usize>,
    /// Where the file is on disk.
    pub abs: PathBuf,
}

impl Original {
    /// The scanned file at `abs`, with the text it was scanned from.
    pub fn new(abs: PathBuf, file: ScannedFile, text: String) -> Original {
        Original {
            starts: rd_srcmap::line_starts(&text),
            file,
            text,
            abs,
        }
    }

    /// The innermost block containing byte `pos`.
    pub fn innermost(&self, pos: usize) -> Option<&str> {
        self.file
            .blocks
            .iter()
            .filter(|b| b.start_byte <= pos && pos < b.end_byte)
            .max_by_key(|b| b.start_byte)
            .map(|b| b.id.as_str())
    }
}

/// The frontend's scanned files, by absolute path.
#[derive(Debug, Default)]
pub struct Originals {
    files: Vec<Original>,
    by_key: HashMap<String, usize>,
    /// The same files by their real path, where it differs: a project
    /// reached through a symbolic link, whose dev server names the real path
    /// (`/private/tmp/…` on macOS for `/tmp/…`).
    by_real: HashMap<String, usize>,
}

impl Originals {
    /// From `(absolute path, scanned file, text)`.
    pub fn new(files: Vec<(PathBuf, ScannedFile, String)>) -> Originals {
        let mut o = Originals::default();
        for (path, file, text) in files {
            let i = o.files.len();
            let key = frontend::path_key(&path);
            if let Some(real) = frontend::real_path(&path) {
                let real = frontend::path_key(&real);
                if real != key {
                    o.by_real.entry(real).or_insert(i);
                }
            }
            o.by_key.insert(key, i);
            o.files.push(Original::new(path, file, text));
        }
        o
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The file at `path`, or whose real path `path` is.
    pub fn by_path(&self, path: &Path) -> Option<&Original> {
        let key = frontend::path_key(path);
        self.by_key
            .get(&key)
            .or_else(|| self.by_real.get(&key))
            .map(|i| &self.files[*i])
    }

    /// The file `path` is once symbolic links are resolved, when `path` goes
    /// through one (reads the file system; for paths `by_path` did not find).
    pub fn by_real_path(&self, path: &Path) -> Option<&Original> {
        let real = frontend::real_path(path)?;
        if frontend::path_key(&real) == frontend::path_key(path) {
            return None;
        }
        self.by_path(&real)
    }

    /// The one file whose path ends with `suffix` (whole segments), if exactly one does.
    pub fn by_suffix(&self, suffix: &str) -> Option<&Original> {
        let mut want = suffix.replace('\\', "/");
        while let Some(rest) = want.strip_prefix("./").or_else(|| want.strip_prefix('/')) {
            want = rest.to_string();
        }
        if cfg!(windows) {
            want = want.to_ascii_lowercase();
        }
        if want.is_empty() {
            return None;
        }
        let tail = format!("/{want}");
        let mut found = self
            .by_key
            .iter()
            .filter(|(k, _)| k.ends_with(&tail) || **k == want);
        let first = found.next()?;
        if found.next().is_some() {
            return None;
        }
        Some(&self.files[*first.1])
    }
}

/// A backend the gateway forwards matching paths to.
#[derive(Debug, Clone)]
pub struct BackendRoute {
    pub name: String,
    /// Path prefixes, matched on whole segments.
    pub prefixes: Vec<String>,
    /// `127.0.0.1:<port>`.
    pub upstream: SocketAddr,
}

#[derive(Debug, Clone)]
pub struct GatewayConfig {
    pub host: IpAddr,
    /// 0 picks a free port.
    pub port: u16,
    /// Random per run; part of every private endpoint path.
    pub nonce: String,
    pub serve: Option<ServeConfig>,
    pub proxy: Option<ProxyConfig>,
    pub backends: Vec<BackendRoute>,
    /// Fixture mode: where `test-begin` / `test-end` calls go.
    pub fixture: Option<mpsc::Sender<FixtureRequest>>,
}

/// `POST /__relicdig/<nonce>/test-begin` from the `@relicdig/playwright` fixture.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct TestBegin {
    pub project: String,
    /// Relative to the project's `testDir`, `/`-separated.
    pub file: String,
    /// Describe titles and the test title, joined by ` › `.
    pub title: String,
    #[serde(default)]
    pub line: u32,
    /// Playwright's repeat index (`--repeat-each`).
    #[serde(default)]
    pub repeat: u32,
}

/// `POST /__relicdig/<nonce>/test-end`.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct TestEnd {
    /// Playwright's `testInfo.status`: passed, failed, timedOut, skipped, interrupted.
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixtureCall {
    Begin(TestBegin),
    End(TestEnd),
}

/// A fixture call; the fixture waits until `reply` is sent.
#[derive(Debug)]
pub struct FixtureRequest {
    pub call: FixtureCall,
    pub reply: oneshot::Sender<Result<(), String>>,
}

impl GatewayConfig {
    pub fn new(nonce: String) -> GatewayConfig {
        GatewayConfig {
            host: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 0,
            nonce,
            serve: None,
            proxy: None,
            backends: Vec::new(),
            fixture: None,
        }
    }
}

/// Something the gateway could not instrument as asked, for `results.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayWarning {
    pub code: String,
    pub file: String,
    pub message: String,
}

/// What proxy mode did with the pages and scripts it served, for run-level
/// warnings. Scripts are counted once per gateway (cache misses).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrontendStats {
    /// HTML pages that got the prelude.
    pub pages: u64,
    /// JavaScript responses looked at.
    pub scripts: u64,
    /// Scripts that got counters.
    pub instrumented: u64,
    /// Passed through: library code (`node_modules`, bundler runtime).
    pub library: u64,
    /// Passed through: not UTF-8.
    pub not_utf8: u64,
    /// Passed through: no source map, and the URL is not a scanned file.
    pub no_map: u64,
    /// Passed through: a map comment, but the map could not be read.
    pub map_unreadable: u64,
    /// Passed through: no map source is a file under `frontend.root`.
    pub not_ours: u64,
    /// Passed through: no block mapped to a block of a scanned file.
    pub no_block: u64,
    /// Passed through: the served code did not parse.
    pub scan_error: u64,
    /// Of `no_map`: Next.js chunks (`/_next/static/`).
    pub next_no_map: u64,
    /// Block hits recorded in a test window.
    pub hits: u64,
    /// Requests from the browser to the frontend dev server that failed
    /// (GET, HEAD and OPTIONS after one retry) and were answered 502.
    pub dev_server_errors: u64,
    /// Dev server requests retried once after a connection error.
    pub retries: u64,
    /// The first few failed requests: `GET /path: error`.
    pub error_samples: Vec<String>,
    /// Turbopack update messages on the Next.js HMR socket.
    pub hmr_updates: u64,
    /// Modules in those messages that got counters.
    pub hmr_modules: u64,
    /// Update messages passed on unchanged because they could not be read or
    /// written again.
    pub hmr_errors: u64,
}

impl FrontendStats {
    /// At most this many failed requests are kept as examples.
    pub const SAMPLES: usize = 5;

    /// Add another gateway's counts (one per worker).
    pub fn add(&mut self, o: &FrontendStats) {
        self.pages += o.pages;
        self.scripts += o.scripts;
        self.instrumented += o.instrumented;
        self.library += o.library;
        self.not_utf8 += o.not_utf8;
        self.no_map += o.no_map;
        self.map_unreadable += o.map_unreadable;
        self.not_ours += o.not_ours;
        self.no_block += o.no_block;
        self.scan_error += o.scan_error;
        self.next_no_map += o.next_no_map;
        self.hits += o.hits;
        self.dev_server_errors += o.dev_server_errors;
        self.retries += o.retries;
        self.hmr_updates += o.hmr_updates;
        self.hmr_modules += o.hmr_modules;
        self.hmr_errors += o.hmr_errors;
        for s in &o.error_samples {
            if self.error_samples.len() < Self::SAMPLES {
                self.error_samples.push(s.clone());
            }
        }
    }

    /// Why scripts were passed through, e.g. `2 with no source map, 3 library code`.
    pub fn reasons(&self) -> String {
        let parts = [
            (self.no_map, "with no source map"),
            (
                self.map_unreadable,
                "with a source map that could not be read",
            ),
            (self.not_ours, "whose source map names none of your files"),
            (self.no_block, "with no block mapped to one of yours"),
            (self.scan_error, "that did not parse"),
            (self.not_utf8, "not UTF-8"),
            (self.library, "library code"),
        ];
        parts
            .iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, what)| format!("{n} {what}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// What the gateway saw during one test window.
#[derive(Debug, Clone, Default)]
pub struct WindowData {
    pub test_id: String,
    pub trace_id: String,
    /// Block IDs hit in the browser.
    pub hits: BTreeSet<String>,
    pub requests: Vec<RequestRecord>,
}

/// Idleness, for the settle window.
#[derive(Debug, Clone, Copy)]
pub struct Activity {
    pub inflight: usize,
    pub last_activity: Instant,
}

struct Window {
    test_id: String,
    trace_id: String,
    hits: HashSet<String>,
    requests: Vec<RequestRecord>,
}

/// Instrumented files: index -> block IDs (`None` = no counter).
#[derive(Default)]
struct Registry {
    /// Never shrinks and an index is never reused: a page loaded before an
    /// edit still calls the counters of the code it has.
    files: Vec<Vec<Option<String>>>,
    scripts: ScriptCache,
    /// Scanned files edited on disk since the scan, scanned again: the newest
    /// version per file (`frontend::path_key`).
    edited: HashMap<String, Arc<Original>>,
    /// (code, file) -> message, once per file.
    warnings: BTreeMap<(String, String), String>,
}

/// What was served for each script URL path: only its newest version, so a
/// long `serve` session with many edits does not keep every old copy.
#[derive(Default)]
struct ScriptCache {
    /// path -> (sha256(path + content), instrumented body; None = served unchanged)
    by_path: HashMap<String, (String, Option<Bytes>)>,
}

impl ScriptCache {
    /// `Some(None)`: this version was served unchanged.
    fn get(&self, path: &str, key: &str) -> Option<Option<Bytes>> {
        self.by_path
            .get(path)
            .filter(|(k, _)| k == key)
            .map(|(_, body)| body.clone())
    }

    fn put(&mut self, path: &str, key: String, body: Option<Bytes>) {
        self.by_path.insert(path.to_string(), (key, body));
    }
}

/// A script being instrumented; other requests for it wait for the result.
type PendingScript = Arc<tokio::sync::OnceCell<Option<Bytes>>>;

struct Inner {
    cfg: GatewayConfig,
    prelude: String,
    /// CSP hash of the prelude as injected into HTML.
    prelude_hash: String,
    /// Proxy mode's dev server.
    upstream: Option<frontend::Upstream>,
    window: Mutex<Option<Window>>,
    registry: RwLock<Registry>,
    /// Scripts being instrumented, by cache key.
    pending_scripts: Mutex<HashMap<String, PendingScript>>,
    inflight: AtomicUsize,
    last_activity: Mutex<Instant>,
    between_tests_hits: AtomicU64,
    /// Requests that finished after their test's window closed.
    late_requests: AtomicU64,
    /// Backend requests still in flight, by request number.
    pending: Mutex<HashMap<u64, Pending>>,
    next_request: AtomicU64,
    client: proxy::Client,
    stats: Mutex<FrontendStats>,
}

/// A backend request that has not finished yet.
struct Pending {
    test_id: String,
    started: Instant,
    method: String,
    path: String,
    backend: String,
    traceparent: String,
}

impl Inner {
    /// Record a warning, once per (code, file).
    fn warn(&self, code: &str, file: &str, message: &str) {
        if let Ok(mut reg) = self.registry.write() {
            reg.warnings
                .entry((code.to_string(), file.to_string()))
                .or_insert_with(|| message.to_string());
        }
    }

    fn touch(&self) {
        if let Ok(mut t) = self.last_activity.lock() {
            *t = Instant::now();
        }
    }

    /// Update the proxy-mode counters.
    fn count(&self, f: impl FnOnce(&mut FrontendStats)) {
        if let Ok(mut s) = self.stats.lock() {
            f(&mut s);
        }
    }

    /// The open window's test ID and trace ID, if any.
    fn window_ids(&self) -> Option<(String, String)> {
        self.window
            .lock()
            .ok()?
            .as_ref()
            .map(|w| (w.test_id.clone(), w.trace_id.clone()))
    }

    /// Record a request in the window it started in; a request that outlives
    /// its test's window is dropped rather than credited to the next test.
    fn record(&self, started_in: &str, rec: RequestRecord) {
        if let Ok(mut w) = self.window.lock() {
            match w.as_mut() {
                Some(w) if w.test_id == started_in => w.requests.push(rec),
                _ => {
                    self.late_requests.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
    }
}

/// A running gateway.
pub struct Gateway {
    addr: SocketAddr,
    inner: Arc<Inner>,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

/// 32 random hex characters.
pub fn new_trace_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// 16 random hex characters.
pub fn new_span_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..16].to_string()
}

/// Whole-segment prefix match: `/api` matches `/api` and `/api/x`, never `/api.js`.
pub fn route_matches(prefix: &str, path: &str) -> bool {
    if prefix == "/" {
        return true;
    }
    path == prefix || (path.starts_with(prefix) && path.as_bytes().get(prefix.len()) == Some(&b'/'))
}

impl Gateway {
    pub async fn start(cfg: GatewayConfig) -> Result<Gateway, GatewayError> {
        let addr = SocketAddr::new(cfg.host, cfg.port);
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .map_err(|source| GatewayError::Bind { addr, source })?;
        let addr = listener
            .local_addr()
            .map_err(|source| GatewayError::Bind { addr, source })?;
        let upstream = match &cfg.proxy {
            Some(p) => Some(frontend::parse_upstream(&p.upstream).map_err(GatewayError::Upstream)?),
            None => None,
        };
        let prelude = instrument::prelude(&cfg.nonce);
        let inner = Arc::new(Inner {
            prelude_hash: csp::script_hash(&prelude),
            prelude,
            upstream,
            cfg,
            window: Mutex::new(None),
            registry: RwLock::new(Registry::default()),
            pending_scripts: Mutex::new(HashMap::new()),
            inflight: AtomicUsize::new(0),
            last_activity: Mutex::new(Instant::now()),
            between_tests_hits: AtomicU64::new(0),
            late_requests: AtomicU64::new(0),
            pending: Mutex::new(HashMap::new()),
            next_request: AtomicU64::new(0),
            client: proxy::client(),
            stats: Mutex::new(FrontendStats::default()),
        });
        let app = Router::new()
            .route("/__relicdig/{nonce}/hits", post(hits))
            .route("/__relicdig/{nonce}/test-begin", post(test_begin))
            .route("/__relicdig/{nonce}/test-end", post(test_end))
            .route("/__relicdig/{nonce}/{*rest}", any(private_unknown))
            .fallback(handle)
            .with_state(inner.clone());
        let (tx, rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await;
        });
        tracing::info!(%addr, "gateway listening");
        Ok(Gateway {
            addr,
            inner,
            shutdown: Some(tx),
            task: Some(task),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Base URL the suite should use.
    pub fn url(&self) -> String {
        // Listening on every interface: this machine reaches it on loopback.
        if self.addr.ip().is_unspecified() {
            return format!("http://127.0.0.1:{}", self.addr.port());
        }
        format!("http://{}", self.addr)
    }

    /// Open a test window: new trace ID, empty hit set and request log.
    pub fn open_window(&self, test_id: &str) -> String {
        let trace_id = new_trace_id();
        if let Ok(mut w) = self.inner.window.lock() {
            *w = Some(Window {
                test_id: test_id.to_string(),
                trace_id: trace_id.clone(),
                hits: HashSet::new(),
                requests: Vec::new(),
            });
        }
        self.inner.touch();
        trace_id
    }

    /// Close the window and return what it collected. Backend requests still
    /// in flight are reported with status 0 (no response yet).
    pub fn close_window(&self) -> WindowData {
        let w = self.inner.window.lock().ok().and_then(|mut w| w.take());
        match w {
            Some(mut w) => {
                if let Ok(pending) = self.inner.pending.lock() {
                    let mut open: Vec<&Pending> = pending
                        .values()
                        .filter(|p| p.test_id == w.test_id)
                        .collect();
                    open.sort_by_key(|p| p.started);
                    for p in open {
                        w.requests.push(RequestRecord {
                            method: p.method.clone(),
                            path: p.path.clone(),
                            status: 0,
                            ms: p.started.elapsed().as_millis() as u64,
                            backend: p.backend.clone(),
                            traceparent: p.traceparent.clone(),
                        });
                    }
                }
                WindowData {
                    test_id: w.test_id,
                    trace_id: w.trace_id,
                    hits: w.hits.into_iter().collect(),
                    requests: w.requests,
                }
            }
            None => WindowData::default(),
        }
    }

    pub fn activity(&self) -> Activity {
        Activity {
            inflight: self.inner.inflight.load(Ordering::SeqCst),
            last_activity: self
                .inner
                .last_activity
                .lock()
                .map(|t| *t)
                .unwrap_or_else(|_| Instant::now()),
        }
    }

    /// Hits that arrived with no window open (dropped).
    pub fn between_tests_hits(&self) -> u64 {
        self.inner.between_tests_hits.load(Ordering::SeqCst)
    }

    /// Backend requests that finished after their test's window closed.
    pub fn late_requests(&self) -> u64 {
        self.inner.late_requests.load(Ordering::SeqCst)
    }

    /// What proxy mode served and instrumented so far.
    pub fn frontend_stats(&self) -> FrontendStats {
        self.inner
            .stats
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    /// Files served without (some) counters, with the reason.
    pub fn warnings(&self) -> Vec<GatewayWarning> {
        self.inner
            .registry
            .read()
            .map(|r| {
                r.warnings
                    .iter()
                    .map(|((code, file), message)| GatewayWarning {
                        code: code.clone(),
                        file: file.clone(),
                        message: message.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
        }
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

async fn hits(
    State(inner): State<Arc<Inner>>,
    AxPath(nonce): AxPath<String>,
    body: Bytes,
) -> Response {
    if nonce != inner.cfg.nonce {
        return StatusCode::NOT_FOUND.into_response();
    }
    inner.touch();
    let Ok(pairs) = serde_json::from_slice::<Vec<(u32, u32)>>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let ids: Vec<String> = match inner.registry.read() {
        Ok(reg) => pairs
            .iter()
            .filter_map(|(f, b)| {
                reg.files
                    .get(*f as usize)
                    .and_then(|blocks| blocks.get(*b as usize))
                    .cloned()
                    .flatten()
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    let mut recorded = false;
    if let Ok(mut w) = inner.window.lock() {
        if let Some(w) = w.as_mut() {
            w.hits.extend(ids.iter().cloned());
            recorded = true;
        }
    }
    if recorded {
        inner.count(|s| s.hits += ids.len() as u64);
    } else {
        inner
            .between_tests_hits
            .fetch_add(ids.len() as u64, Ordering::SeqCst);
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn test_begin(
    State(inner): State<Arc<Inner>>,
    AxPath(nonce): AxPath<String>,
    body: Result<axum::Json<TestBegin>, axum::extract::rejection::JsonRejection>,
) -> Response {
    match body {
        Ok(axum::Json(b)) => fixture_call(&inner, &nonce, FixtureCall::Begin(b)).await,
        Err(e) => (StatusCode::BAD_REQUEST, format!("bad test-begin body: {e}")).into_response(),
    }
}

async fn test_end(
    State(inner): State<Arc<Inner>>,
    AxPath(nonce): AxPath<String>,
    body: Result<axum::Json<TestEnd>, axum::extract::rejection::JsonRejection>,
) -> Response {
    match body {
        Ok(axum::Json(e)) => fixture_call(&inner, &nonce, FixtureCall::End(e)).await,
        Err(e) => (StatusCode::BAD_REQUEST, format!("bad test-end body: {e}")).into_response(),
    }
}

/// Hand a fixture call to the run and wait until it has reset or read the
/// backends; the fixture blocks on this response.
async fn fixture_call(inner: &Inner, nonce: &str, call: FixtureCall) -> Response {
    if nonce != inner.cfg.nonce {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(tx) = inner.cfg.fixture.as_ref() else {
        return (
            StatusCode::CONFLICT,
            "RelicDig is not running in fixture mode (run.mode: fixture)",
        )
            .into_response();
    };
    let (reply, wait) = oneshot::channel();
    if tx.send(FixtureRequest { call, reply }).await.is_err() {
        return (StatusCode::SERVICE_UNAVAILABLE, "the run has ended").into_response();
    }
    match wait.await {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(m)) => (StatusCode::INTERNAL_SERVER_ERROR, m).into_response(),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, "the run has ended").into_response(),
    }
}

async fn private_unknown() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

async fn handle(State(inner): State<Arc<Inner>>, req: Request<Body>) -> Response {
    inner.touch();
    let path = req.uri().path().to_string();
    if path.starts_with(PRIVATE_PREFIX) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(backend) = inner
        .cfg
        .backends
        .iter()
        .find(|b| b.prefixes.iter().any(|p| route_matches(p, &path)))
        .cloned()
    {
        return proxy::forward(&inner, &backend, req).await;
    }
    if let Some(p) = &inner.cfg.proxy {
        return frontend::proxy(&inner, p, req).await;
    }
    if inner.cfg.serve.is_some() {
        return serve::serve(&inner, req).await;
    }
    (
        StatusCode::NOT_FOUND,
        "RelicDig gateway: no frontend configured",
    )
        .into_response()
}

/// HTTP status of `GET <upstream><path>`, or `None` when nothing answers.
pub async fn upstream_status(upstream: &str, path: &str) -> Option<u16> {
    let up = frontend::parse_upstream(upstream).ok()?;
    let uri = format!(
        "http://{}{}",
        up.authority,
        if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        }
    )
    .parse::<hyper::Uri>()
    .ok()?;
    let req = hyper::Request::get(uri)
        .body(http_body_util::Full::new(Bytes::new()))
        .ok()?;
    let resp = tokio::time::timeout(Duration::from_secs(5), proxy::client().request(req))
        .await
        .ok()?
        .ok()?;
    Some(resp.status().as_u16())
}

#[cfg(test)]
mod tests;
