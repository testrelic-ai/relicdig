// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Git sources end to end against a local server that plays GitHub: its
//! REST API for ref resolution and Git smart HTTP (`git http-backend` as
//! CGI), both of which require an `Authorization` header.
//!
//! M6 acceptance: no token appears in the logs, stdout or stderr, the argv
//! of any `git` RelicDig ran, or any file in the mirror and the worktree
//! (`.git/config` included).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::{Arc, Mutex};

use assert_cmd::Command;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::Response;
use base64::Engine;

const TOKEN: &str = "ghp_FAKE0leak0test0token0do0not0use0123";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = StdCommand::new("git")
        .args([
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

#[derive(Default)]
struct Seen {
    /// (method, path, authorization header)
    requests: Vec<(String, String, Option<String>)>,
}

struct Srv {
    root: PathBuf,
    refs: HashMap<String, String>,
    git_auth: String,
    api_auth: String,
    seen: Mutex<Seen>,
}

fn reply(status: u16, headers: &[(&str, &str)], body: Vec<u8>) -> Response {
    let mut b = Response::builder().status(status);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    b.body(Body::from(body)).unwrap()
}

/// Run `git http-backend` as a CGI program for one request.
async fn cgi(s: &Srv, method: &Method, uri: &Uri, headers: &HeaderMap, body: Bytes) -> Response {
    use tokio::io::AsyncWriteExt;
    let h = |k: &str| {
        headers
            .get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string()
    };
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("http-backend")
        .env("GIT_PROJECT_ROOT", &s.root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("PATH_INFO", uri.path())
        .env("REQUEST_METHOD", method.as_str())
        .env("QUERY_STRING", uri.query().unwrap_or(""))
        .env("CONTENT_TYPE", h("content-type"))
        .env("CONTENT_LENGTH", body.len().to_string())
        .env("HTTP_CONTENT_ENCODING", h("content-encoding"))
        .env("HTTP_GIT_PROTOCOL", h("git-protocol"))
        .env("GIT_PROTOCOL", h("git-protocol"))
        .env("REMOTE_USER", "relicdig-test")
        .env("REMOTE_ADDR", "127.0.0.1")
        .env_remove("GIT_DIR")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&body).await.unwrap();
    drop(stdin);
    let out = child.wait_with_output().await.unwrap();
    let raw = out.stdout;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (i, 4))
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2)));
    let Some((i, sep)) = split else {
        return reply(500, &[], raw);
    };
    let head = String::from_utf8_lossy(&raw[..i]).into_owned();
    let mut status = 200;
    let mut b = Response::builder();
    for line in head.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let (k, v) = (k.trim(), v.trim());
            if k.eq_ignore_ascii_case("status") {
                status = v.split_whitespace().next().unwrap().parse().unwrap();
            } else {
                b = b.header(k, v);
            }
        }
    }
    b.status(status)
        .body(Body::from(raw[i + sep..].to_vec()))
        .unwrap()
}

async fn handle(
    State(s): State<Arc<Srv>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    s.seen.lock().unwrap().requests.push((
        method.to_string(),
        uri.path().to_string(),
        auth.clone(),
    ));
    if uri.path() == "/api/v3/user" {
        if auth.as_deref() != Some(s.api_auth.as_str()) {
            return reply(401, &[], br#"{"message":"Bad credentials"}"#.to_vec());
        }
        return reply(
            200,
            &[("x-oauth-scopes", "repo")],
            br#"{"login":"octocat","name":"The Octocat"}"#.to_vec(),
        );
    }
    if let Some(r) = uri.path().strip_prefix("/api/v3/repos/acme/shop/commits/") {
        if auth.as_deref() != Some(s.api_auth.as_str()) {
            return reply(401, &[], br#"{"message":"Bad credentials"}"#.to_vec());
        }
        return match s.refs.get(r) {
            Some(sha) => reply(200, &[], sha.clone().into_bytes()),
            None => reply(404, &[], br#"{"message":"Not Found"}"#.to_vec()),
        };
    }
    if auth.as_deref() != Some(s.git_auth.as_str()) {
        return reply(
            StatusCode::UNAUTHORIZED.as_u16(),
            &[("www-authenticate", "Basic realm=\"relicdig-test\"")],
            b"auth required".to_vec(),
        );
    }
    cgi(&s, &method, &uri, &headers, body).await
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
    port: u16,
    head: String,
    srv: Arc<Srv>,
}

/// An upstream repository served at /acme/shop.git, and a project whose
/// three roles point at it.
fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let up = root.join("upstream");
    std::fs::create_dir_all(&up).unwrap();
    git(&up, &["init", "-q"]);
    write(
        &up.join("web/src/index.html"),
        "<script src=app.js></script>\n",
    );
    write(&up.join("web/src/app.js"), "function pay() { return 1; }\n");
    write(
        &up.join("api/src/server.js"),
        "function api() { return 2; }\n",
    );
    write(
        &up.join("tests/a.spec.js"),
        "const { test } = require('@playwright/test');\ntest('pays', async () => {});\n",
    );
    git(&up, &["add", "."]);
    git(&up, &["commit", "-qm", "one"]);
    let head = git(&up, &["rev-parse", "HEAD"]);
    let served = root.join("served");
    std::fs::create_dir_all(served.join("acme")).unwrap();
    git(
        &root,
        &[
            "clone",
            "-q",
            "--bare",
            up.to_str().unwrap(),
            served.join("acme/shop.git").to_str().unwrap(),
        ],
    );
    let bare = served.join("acme/shop.git");
    git(&bare, &["config", "uploadpack.allowFilter", "true"]);
    git(&bare, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    git(&bare, &["config", "http.receivepack", "false"]);

    let b64 = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{TOKEN}"));
    let srv = Arc::new(Srv {
        root: served,
        refs: HashMap::from([("main".to_string(), head.clone())]),
        git_auth: format!("Basic {b64}"),
        api_auth: format!("Bearer {TOKEN}"),
        seen: Mutex::new(Seen::default()),
    });
    let (tx, rx) = std::sync::mpsc::channel();
    let state = srv.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap().port()).unwrap();
            let app = Router::new().fallback(handle).with_state(state);
            axum::serve(listener, app).await.unwrap();
        });
    });
    let port = rx.recv().unwrap();

    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(
        project.join("relicdig.yaml"),
        "version: 1\nproject: leak\nsources:\n  shop: { git: { provider: github, repo: acme/shop, ref: main } }\nfrontend: { source: shop, root: web/src }\nbackend: { source: shop, root: api/src, runtime: node, entry: api/src/server.js }\ne2e: { source: shop, root: tests }\n",
    )
    .unwrap();
    std::fs::write(root.join("empty.gitconfig"), "").unwrap();
    Fixture {
        _tmp: tmp,
        root,
        project,
        port,
        head,
        srv,
    }
}

fn bin(f: &Fixture, token: bool) -> Command {
    let mut c = Command::cargo_bin("relicdig").unwrap();
    c.current_dir(&f.project)
        .env("NO_COLOR", "1")
        .env(
            "RELICDIG_GITHUB_WEB_URL",
            format!("http://127.0.0.1:{}", f.port),
        )
        .env(
            "RELICDIG_GITHUB_API_URL",
            format!("http://127.0.0.1:{}/api/v3", f.port),
        )
        .env("RELICDIG_CACHE_DIR", f.root.join("cache"))
        .env("RELICDIG_CONFIG_DIR", f.root.join("config"))
        .env("RELICDIG_NO_KEYRING", "1")
        .env("RELICDIG_TEST_GIT_ARGV_LOG", f.root.join("argv.log"))
        // No machine-wide Git settings (credential managers, URL rewrites).
        .env("GIT_CONFIG_GLOBAL", f.root.join("empty.gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1");
    for v in [
        "RELICDIG_CONFIG",
        "RELICDIG_GITHUB_TOKEN",
        "GITHUB_TOKEN",
        "GITHUB_SERVER_URL",
        "RELICDIG_LOG",
        "RELICDIG_YES",
    ] {
        c.env_remove(v);
    }
    if token {
        c.env("RELICDIG_GITHUB_TOKEN", TOKEN);
    }
    c
}

/// Every file under `dir` whose bytes contain `needle`.
fn files_containing(dir: &Path, needle: &[u8]) -> Vec<PathBuf> {
    let mut hits = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(bytes) = std::fs::read(&p) {
                if bytes.windows(needle.len()).any(|w| w == needle) {
                    hits.push(p);
                }
            }
        }
    }
    hits
}

#[test]
fn no_token_in_logs_argv_or_git_config() {
    let f = fixture();
    let log = f.root.join("relicdig.log");
    let out = bin(&f, true)
        .args(["-vv", "--log-file"])
        .arg(&log)
        .args(["sources", "sync"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdout:\n{stdout}\nstderr:\n{stderr}");
    assert!(
        stdout.contains(&f.head),
        "the resolved commit is printed: {stdout}"
    );

    // The server saw the credentials, so they really were sent.
    let seen = f.srv.seen.lock().unwrap().requests.clone();
    assert!(
        seen.iter()
            .any(|(_, p, a)| p.starts_with("/api/v3/")
                && a.as_deref() == Some(f.srv.api_auth.as_str())),
        "{seen:?}"
    );
    assert!(
        seen.iter().any(|(_, p, a)| p.contains("/acme/shop.git/")
            && a.as_deref() == Some(f.srv.git_auth.as_str())),
        "{seen:?}"
    );

    let b64 = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{TOKEN}"));
    let needles: [&str; 2] = [TOKEN, &b64];
    let log_text = std::fs::read_to_string(&log).unwrap();
    assert!(
        log_text.contains("git clone"),
        "git argv is logged at debug level:\n{log_text}"
    );
    let argv = std::fs::read_to_string(f.root.join("argv.log")).unwrap();
    assert!(argv.contains("\"clone\""), "{argv}");
    assert!(argv.contains("\"worktree\""), "{argv}");
    for n in needles {
        assert!(!stdout.contains(n), "token on stdout");
        assert!(!stderr.contains(n), "token on stderr");
        assert!(!log_text.contains(n), "token in the log file");
        assert!(!argv.contains(n), "token in a git argv");
    }

    let mirror = f.root.join("cache/repos/github/github.com/acme/shop.git");
    let work = f.project.join(".relicdig/work");
    let worktree = work.join(format!("shop@{}", &f.head[..12]));
    assert!(mirror.join("config").is_file());
    assert!(worktree.join(".git").is_file());
    assert!(worktree.join("web/src/app.js").is_file());
    let cfg = std::fs::read_to_string(mirror.join("config")).unwrap();
    assert!(cfg.contains("url = http://127.0.0.1:"), "{cfg}");
    for n in needles {
        for dir in [&mirror, &work] {
            let hits = files_containing(dir, n.as_bytes());
            assert!(hits.is_empty(), "token found in {hits:?}");
        }
    }
    for dir in [&mirror, &work] {
        let hits = files_containing(dir, b"extraheader");
        let hits2 = files_containing(dir, b"extraHeader");
        assert!(hits.is_empty() && hits2.is_empty(), "{hits:?} {hits2:?}");
    }

    // `scan` reports the source as results.json will: provider, host,
    // repo, ref, commit and the worktree.
    let out = bin(&f, true).args(["scan", "--json"]).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    let src = text
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|v| v["event"] == "source_resolved")
        .expect("source_resolved");
    assert_eq!(src["kind"], "git");
    assert_eq!(src["provider"], "github");
    assert_eq!(src["host"], "github.com");
    assert_eq!(src["repo"], "acme/shop");
    assert_eq!(src["ref"], "main");
    assert_eq!(src["commit"], f.head.as_str());
    assert!(src["path"].as_str().unwrap().contains("shop@"));
    let done = text
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|v| v["event"] == "scan_done")
        .expect("scan_done");
    assert_eq!(done["frontend"]["blocks"], 1);
    assert_eq!(done["backend"]["blocks"], 1);
    assert!(!text.contains(TOKEN));
}

#[test]
fn remote_commands_need_approval_and_bad_refs_or_credentials_fail_cleanly() {
    let f = fixture();
    // Not a terminal and no --yes: refuse before running anything.
    let out = bin(&f, true).arg("run").output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("--yes"), "{stderr}");
    assert!(stderr.contains("e2e: npx playwright test"), "{stderr}");
    assert!(
        stderr.contains("backend: node api/src/server.js"),
        "{stderr}"
    );
    assert!(!f.project.join(".relicdig/runs").exists(), "nothing ran");

    // A ref the provider does not know.
    let out = bin(&f, true)
        .args(["run", "--yes", "--ref", "shop=nope"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("ref `nope` in acme/shop"), "{stderr}");
    assert!(stderr.contains("no access"), "{stderr}");

    // --ref on a source that does not exist.
    let out = bin(&f, true)
        .args(["run", "--ref", "web=main"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no source `web`"));

    // No credential: the server refuses git, and the message says how to log in.
    let out = bin(&f, false).args(["sources", "sync"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(stderr.contains("relicdig auth login github"), "{stderr}");
}

#[test]
fn serve_and_doctor_start_ask_before_starting_remote_code() {
    let f = fixture();
    // serve lists only what it starts: it never installs or runs the suite.
    let out = bin(&f, true).arg("serve").output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("--yes"), "{stderr}");
    assert!(
        stderr.contains("backend: node api/src/server.js"),
        "{stderr}"
    );
    assert!(!stderr.contains("e2e: npx playwright test"), "{stderr}");
    // The run folder comes before the stack in `serve`: none means nothing started.
    assert!(!f.project.join(".relicdig/runs").exists(), "nothing ran");

    // doctor --start asks the same before the stack starts, and fails the check.
    let out = bin(&f, true).args(["doctor", "--start"]).output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.status.code(), Some(3), "{text}");
    assert!(text.contains("the stack did not start"), "{text}");
    assert!(text.contains("pass --yes"), "{text}");
    assert!(text.contains("backend: node api/src/server.js"), "{text}");
    assert!(!text.contains("e2e: npx playwright test"), "{text}");
}

#[test]
fn login_with_a_token_then_status_sync_and_logout() {
    let f = fixture();
    let creds = f.root.join("config/credentials.toml");

    let out = bin(&f, false).args(["auth", "status"]).output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("No Git credentials"));

    // A wrong token is checked and not stored.
    let out = bin(&f, false)
        .args([
            "auth",
            "login",
            "github",
            "--with-token",
            "--insecure-storage",
        ])
        .write_stdin("ghp_wrongwrongwrongwrong\n")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(stderr.contains("rejected the credential"), "{stderr}");
    assert!(!creds.exists());

    // The right one is stored in the 0600 file, with its login and scopes.
    let out = bin(&f, false)
        .args([
            "auth",
            "login",
            "github",
            "--with-token",
            "--insecure-storage",
        ])
        .write_stdin(format!("{TOKEN}\n"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("Logged in to github.com as octocat (credentials file)"),
        "{stdout}"
    );
    assert!(!stdout.contains(TOKEN));
    assert!(std::fs::read_to_string(&creds).unwrap().contains(TOKEN));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&creds).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let out = bin(&f, false).args(["auth", "status"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("github.com  octocat  scopes repo"),
        "{stdout}"
    );
    assert!(stdout.contains("credentials file"), "{stdout}");
    assert!(!stdout.contains(TOKEN));

    // The stored login is used when no variable is set.
    let out = bin(&f, false).args(["sources", "sync"]).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = bin(&f, true).args(["auth", "status"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("token from RELICDIG_GITHUB_TOKEN"),
        "{stdout}"
    );
    assert!(stdout.contains("overridden by a variable"), "{stdout}");

    let out = bin(&f, false)
        .args(["auth", "logout", "github"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("Logged out of github.com (octocat)"));
    assert!(!creds.exists());

    // Without a compiled-in client ID, device login explains the way out.
    let out = bin(&f, false)
        .args(["auth", "login", "gitlab", "--insecure-storage"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    if option_env!("RELICDIG_GITLAB_CLIENT_ID").is_none() {
        assert_eq!(out.status.code(), Some(2), "{stderr}");
        assert!(stderr.contains("--with-token"), "{stderr}");
        assert!(stderr.contains("--client-id"), "{stderr}");
    }
}
