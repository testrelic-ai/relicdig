// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

use super::attach::rewrite_ws;
use super::checks::{
    SourceHash, compare_hashes, compose_version_problem, remote_host_problem, service_problems,
};
use super::model::{parse, parse_hashes, parse_published, parse_state, parse_version};
use super::overrides::{EnvValue, Override, ServiceOverride};
use super::pathmap::{PathMap, clean_posix, container_path};
use super::*;

/// A host path in the platform's form: `/repo/x` stays as is on Unix and
/// becomes `C:\repo\x` on Windows.
fn host(p: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!("C:{}", p.replace('/', "\\")))
    } else {
        PathBuf::from(p)
    }
}

#[test]
fn project_names_are_compose_safe() {
    assert_eq!(slug("20261214T101112Z-a1b2c3"), "20261214t101112z-a1b2c3");
    assert_eq!(slug("Shop Node!"), "shop-node");
    assert_eq!(slug("--"), "x");
}

#[test]
fn compose_model_is_read_from_recorded_config() {
    let m = parse(include_str!("testdata/compose-config.json")).unwrap();
    assert_eq!(
        m.services.keys().collect::<Vec<_>>(),
        ["api", "db", "web", "worker"]
    );
    let api = &m.services["api"];
    assert!(api.is_built());
    assert_eq!(
        api.build_context.as_deref(),
        Some(std::path::Path::new(
            "/home/runner/work/relicdig/relicdig/examples/shop-node/backend"
        ))
    );
    assert_eq!(api.image, None);
    assert!(!api.has_ports);
    assert_eq!(api.env("NODE_OPTIONS"), Some("--enable-source-maps"));
    assert_eq!(api.env("PASSED_THROUGH"), Some(""));
    assert_eq!(api.env("MISSING"), None);
    let db = &m.services["db"];
    assert!(db.has_ports && !db.is_built());
    assert_eq!(db.image.as_deref(), Some("postgres:16-alpine"));
    let web = &m.services["web"];
    assert_eq!(web.working_dir.as_deref(), Some("/srv/web"));
    assert_eq!(
        web.binds.len(),
        1,
        "named and anonymous volumes are not binds"
    );
    assert_eq!(web.binds[0].target, "/srv/web");
    assert_eq!(web.container_name.as_deref(), Some("shop-web"));
    assert_eq!(web.replicas, Some(2));
    assert_eq!(m.services["worker"].network_mode.as_deref(), Some("host"));
    assert!(parse("{}").is_err());
    assert!(parse("services: {}").is_err(), "only JSON is read");
}

#[test]
fn service_problems_name_the_role_and_the_fix() {
    let m = parse(include_str!("testdata/compose-config.json")).unwrap();
    let problems = service_problems(
        &m,
        &[
            ("backend[0].docker", "api"),
            ("frontend.docker", "web"),
            ("backend[1].docker", "worker"),
            ("backend[2].docker", "nope"),
        ],
    );
    insta::assert_snapshot!(problems.join("\n"));
}

#[test]
fn published_ports_must_be_on_loopback() {
    assert_eq!(parse_published("127.0.0.1:49153\n"), Ok(Some(49153)));
    assert_eq!(parse_published("[::1]:49154"), Ok(Some(49154)));
    assert_eq!(parse_published(""), Ok(None));
    assert_eq!(parse_published(":0\n"), Ok(None));
    assert!(parse_published("0.0.0.0:4000").is_err());
    assert!(parse_published(":::4000").is_err());
    assert!(parse_published("127.0.0.1:x").is_err());
}

#[test]
fn container_state_and_versions_parse() {
    let s = parse_state(r#"{"Status":"running","Running":true,"Paused":false,"ExitCode":0,"StartedAt":"2026-12-14T10:11:12.123Z"}"#).unwrap();
    assert!(s.running && !s.ended());
    let s = parse_state(r#"{"Status":"exited","Running":false,"ExitCode":86,"StartedAt":"x"}"#)
        .unwrap();
    assert!(s.ended());
    assert_eq!(s.exit_code, 86);
    let s = parse_state(r#"{"Status":"restarting","Running":false,"ExitCode":1,"StartedAt":"x"}"#)
        .unwrap();
    assert!(!s.ended(), "a restarting container may still come up");
    assert_eq!(parse_state("nope"), None);

    assert_eq!(parse_version("2.29.7\n"), Some((2, 29, 7)));
    assert_eq!(parse_version("v2.24.4-desktop.1"), Some((2, 24, 4)));
    assert_eq!(parse_version("1.29"), Some((1, 29, 0)));
    assert_eq!(compose_version_problem("2.29.7", true), None);
    assert_eq!(compose_version_problem("2.20.0", false), None);
    assert!(
        compose_version_problem("2.20.0", true)
            .unwrap()
            .contains("2.24.4")
    );
    assert!(
        compose_version_problem("1.29.2", false)
            .unwrap()
            .contains("v1")
    );
    assert!(compose_version_problem("abc", false).is_some());
}

#[test]
fn remote_engines_are_refused() {
    assert_eq!(remote_host_problem(None), None);
    assert_eq!(remote_host_problem(Some("")), None);
    assert_eq!(
        remote_host_problem(Some("unix:///var/run/docker.sock")),
        None
    );
    assert_eq!(
        remote_host_problem(Some("npipe:////./pipe/docker_engine")),
        None
    );
    assert_eq!(remote_host_problem(Some("tcp://127.0.0.1:2375")), None);
    assert_eq!(remote_host_problem(Some("tcp://localhost:2376")), None);
    let p = remote_host_problem(Some("ssh://ci@build-box")).unwrap();
    assert!(
        p.contains("ssh://ci@build-box") && p.contains("127.0.0.1"),
        "{p}"
    );
    assert!(remote_host_problem(Some("tcp://10.0.0.5:2376")).is_some());
}

#[test]
fn hashes_from_sha256sum_and_the_fallbacks() {
    let a = "a".repeat(64);
    let b = "B".repeat(64);
    let out = format!(
        "{a}  /app/src/server.js\n{b} */app/src/coupons.js\nsha256sum: /app/src/gone.js: No such file or directory\n"
    );
    let found = parse_hashes(&out);
    assert_eq!(found["/app/src/server.js"], a);
    assert_eq!(found["/app/src/coupons.js"], "b".repeat(64));
    assert_eq!(found.len(), 2);
    let files = vec![
        SourceHash {
            name: "backend/src/server.js".into(),
            container: "/app/src/server.js".into(),
            sha256: a.clone(),
        },
        SourceHash {
            name: "backend/src/coupons.js".into(),
            container: "/app/src/coupons.js".into(),
            sha256: a.clone(),
        },
        SourceHash {
            name: "backend/src/gone.js".into(),
            container: "/app/src/gone.js".into(),
            sha256: a,
        },
    ];
    assert_eq!(
        compare_hashes(&files, &found),
        vec![
            ("backend/src/coupons.js".to_string(), "differs"),
            ("backend/src/gone.js".to_string(), "missing"),
        ]
    );
}

#[test]
fn container_paths_from_script_urls() {
    assert_eq!(
        container_path("file:///app/src/server.js").as_deref(),
        Some("/app/src/server.js")
    );
    assert_eq!(
        container_path("file:///app/my%20src/a.js").as_deref(),
        Some("/app/my src/a.js")
    );
    assert_eq!(
        container_path("/srv/app/../app/main.py").as_deref(),
        Some("/srv/app/main.py")
    );
    assert_eq!(container_path("node:internal/main"), None);
    assert_eq!(container_path("file://host/share/a.js"), None);
    assert_eq!(clean_posix("/app//src/./x/"), "/app/src/x");
}

#[test]
fn longest_container_prefix_wins() {
    let mut m = PathMap::new();
    m.insert("/app", host("/repo/backend"));
    m.insert("/app/src/vendor/", host("/repo/vendor"));
    assert_eq!(
        m.to_host("/app/src/server.js"),
        Some(host("/repo/backend/src/server.js"))
    );
    assert_eq!(
        m.to_host("/app/src/vendor/lib.js"),
        Some(host("/repo/vendor/lib.js"))
    );
    assert_eq!(m.to_host("/app"), Some(host("/repo/backend")));
    assert_eq!(m.to_host("/application/x.js"), None, "whole segments only");
    assert_eq!(m.to_host("/usr/lib/node/x.js"), None);

    assert_eq!(
        m.to_container(&host("/repo/backend/src/server.js"))
            .as_deref(),
        Some("/app/src/server.js")
    );
    assert_eq!(
        m.to_container(&host("/repo/vendor/lib.js")).as_deref(),
        Some("/app/src/vendor/lib.js")
    );
    assert_eq!(
        m.to_container(&host("/repo/backend")).as_deref(),
        Some("/app")
    );
    assert_eq!(m.to_container(&host("/repo/backendx/a.js")), None);
    assert_eq!(m.to_container(&host("/elsewhere/a.js")), None);

    // A root mapping catches everything else.
    let mut root = PathMap::new();
    root.insert("/", host("/rootfs"));
    assert_eq!(root.to_host("/etc/x"), Some(host("/rootfs/etc/x")));
    assert_eq!(
        root.to_container(&host("/rootfs/etc/x")).as_deref(),
        Some("/etc/x")
    );
}

#[cfg(windows)]
#[test]
fn windows_host_paths_match_without_case() {
    let mut m = PathMap::new();
    m.insert("/app", PathBuf::from(r"C:\Repo\Shop\backend"));
    assert_eq!(
        m.to_container(std::path::Path::new(r"c:\repo\shop\backend\src\Server.js"))
            .as_deref(),
        Some("/app/src/Server.js"),
        "the remainder keeps its case"
    );
    assert_eq!(
        m.to_container(std::path::Path::new(r"\\?\C:\Repo\Shop\backend\src\a.js"))
            .as_deref(),
        Some("/app/src/a.js")
    );
}

#[test]
fn inspector_urls_point_at_the_published_port() {
    assert_eq!(
        rewrite_ws("ws://0.0.0.0:9229/0f2c-41aa", 49160).as_deref(),
        Some("ws://127.0.0.1:49160/0f2c-41aa")
    );
    assert_eq!(
        rewrite_ws("ws://127.0.0.1:49160/x", 49160).as_deref(),
        Some("ws://127.0.0.1:49160/x")
    );
    assert_eq!(rewrite_ws("wss://x/y", 1), None);
}

#[test]
fn override_file_for_a_worker() {
    let agents = host("/tmp/relicdig-agents-0123456789ab");
    let o = Override {
        comment: vec![
            "Written by RelicDig for run 20261214T101112Z-a1b2c3, worker 1.".into(),
            "Layered over your Compose files with -f; your files are not changed.".into(),
        ],
        services: vec![
            ServiceOverride {
                name: "api".into(),
                image: Some("rd-shop-node-5f1e2a-api".into()),
                publish: vec![4000, INSPECT_PORT],
                agents: Some(agents.clone()),
                environment: vec![
                    (
                        "NODE_OPTIONS".into(),
                        EnvValue::Literal(
                            "--enable-source-maps --require /relicdig/node/boot.cjs".into(),
                        ),
                    ),
                    (
                        "RELICDIG_INSPECT_HOST".into(),
                        EnvValue::Literal("0.0.0.0".into()),
                    ),
                    (
                        "RELICDIG_INSPECT_PORT".into(),
                        EnvValue::Literal("9229".into()),
                    ),
                    (
                        "RELICDIG_BACKEND_ROOT".into(),
                        EnvValue::Literal("/app/src".into()),
                    ),
                    ("RD_WORKER".into(), EnvValue::Literal("1".into())),
                    ("PRICE".into(), EnvValue::Literal("$5 \"off\"".into())),
                ],
                ..Default::default()
            },
            ServiceOverride {
                name: "py".into(),
                publish: vec![8000, AGENT_PORT],
                replace_ports: true,
                agents: Some(agents),
                environment: vec![
                    (
                        "PYTHONPATH".into(),
                        EnvValue::Literal("/relicdig/python".into()),
                    ),
                    (
                        "RELICDIG_TOKEN".into(),
                        EnvValue::Reference(format!("${{{TOKEN_VAR}}}")),
                    ),
                ],
                ..Default::default()
            },
            ServiceOverride {
                name: "db".into(),
                replace_ports: true,
                reset_container_name: true,
                ..Default::default()
            },
            ServiceOverride {
                name: "cache".into(),
                ..Default::default()
            },
            ServiceOverride {
                name: "e2e".into(),
                extra_hosts: vec!["host.docker.internal:host-gateway".into()],
                ..Default::default()
            },
        ],
    };
    // The agents folder as the YAML (JSON-style) string holds it.
    let quoted = serde_json::to_string(
        &host("/tmp/relicdig-agents-0123456789ab")
            .display()
            .to_string(),
    )
    .unwrap();
    let text = o.render().replace(&quoted, "\"<agents>\"");
    insta::assert_snapshot!(text);
    assert_eq!(Override::default().render(), "services: {}\n");
}

#[tokio::test]
async fn relay_follows_the_published_port() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    async fn echo_server(tag: &'static [u8]) -> u16 {
        let l = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let _ = s.write_all(tag).await;
            }
        });
        port
    }
    async fn read_from(port: u16) -> Vec<u8> {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let mut buf = Vec::new();
        let _ =
            tokio::time::timeout(std::time::Duration::from_secs(5), s.read_to_end(&mut buf)).await;
        buf
    }
    let first = echo_server(b"first").await;
    let second = echo_server(b"second").await;
    let target = Arc::new(AtomicU16::new(first));
    let relay = Relay::start(target.clone()).await.unwrap();
    // The echo servers never close, so read just what they send.
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", relay.port))
        .await
        .unwrap();
    let mut buf = [0u8; 5];
    s.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"first");
    target.store(second, Ordering::SeqCst);
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", relay.port))
        .await
        .unwrap();
    let mut buf = [0u8; 6];
    s.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"second");
    // With no target the relay drops the connection.
    target.store(0, Ordering::SeqCst);
    assert!(read_from(relay.port).await.is_empty());
}
