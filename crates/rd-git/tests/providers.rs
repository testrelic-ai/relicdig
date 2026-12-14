// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Every provider against a wiremock server: login (device flow with
//! `authorization_pending` and `slow_down`), refresh, whoami, repository
//! lists across pages, ref resolution (branch, tag, SHA), comment upsert
//! (create, then update in place), and 401 / 404 handling.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rd_git::{
    Credential, Endpoints, Error, LoginPrompt, Options, Origin, PrRef, Provider, ProviderKind,
    RepoScope, SUMMARY_MARKER, TokenType,
};
use secrecy::{ExposeSecret, SecretString};
use serde_json::json;
use wiremock::matchers::{body_string_contains, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SHA1: &str = "9f3c2a1b4d5e6f708192a3b4c5d6e7f8091a2b3c";
const SHA2: &str = "1111111111111111111111111111111111111111";
const SHA3: &str = "2222222222222222222222222222222222222222";

fn opts() -> Options {
    Options {
        poll_unit: Duration::from_millis(1),
        pkce_port: 0,
        pkce_timeout: Duration::from_secs(20),
    }
}

fn client(kind: ProviderKind, server: &MockServer) -> Box<dyn Provider> {
    rd_git::provider(kind, Endpoints::test(kind, &server.uri()), opts()).unwrap()
}

fn cred(kind: ProviderKind, token: &str, tt: TokenType) -> Credential {
    let mut c = Credential::from_token(
        kind,
        kind.default_host(),
        SecretString::from(token.to_string()),
        tt,
        Origin::Keychain,
    );
    c.login = Some("me".into());
    c
}

fn oauth_cred(kind: ProviderKind, token: &str, refresh: &str) -> Credential {
    let mut c = cred(kind, token, TokenType::Oauth);
    c.refresh_token = Some(SecretString::from(refresh.to_string()));
    c.client_id = Some("client-123".into());
    c.expires_at = Some(0);
    c
}

/// A prompt that remembers what it showed.
fn recorder() -> (
    Arc<Mutex<Vec<LoginPrompt>>>,
    impl Fn(&LoginPrompt) + Send + Sync,
) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    (seen, move |p: &LoginPrompt| {
        s2.lock().unwrap().push(p.clone())
    })
}

/// The token endpoint answers pending, then slow_down, then a token.
async fn mount_polls(
    server: &MockServer,
    token_path: &str,
    pending_status: u16,
    token: serde_json::Value,
) {
    Mock::given(method("POST"))
        .and(path(token_path))
        .and(body_string_contains("device_code=dc-1"))
        .respond_with(
            ResponseTemplate::new(pending_status)
                .set_body_json(json!({ "error": "authorization_pending" })),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path(token_path))
        .and(body_string_contains("device_code=dc-1"))
        .respond_with(
            ResponseTemplate::new(pending_status)
                .set_body_json(json!({ "error": "slow_down", "interval": 2 })),
        )
        .up_to_n_times(1)
        .with_priority(2)
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path(token_path))
        .and(body_string_contains("device_code=dc-1"))
        .and(body_string_contains("client_id=client-123"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token))
        .with_priority(3)
        .expect(1)
        .mount(server)
        .await;
}

async fn token_polls(server: &MockServer, token_path: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == token_path)
        .count()
}

fn device_start() -> serde_json::Value {
    json!({
        "device_code": "dc-1",
        "user_code": "ABCD-1234",
        "verification_uri": "https://example.test/device",
        "expires_in": 900,
        "interval": 1
    })
}

fn assert_unauthorized(e: Error, provider: &str) {
    let msg = e.to_string();
    assert!(matches!(e, Error::Unauthorized { .. }), "{msg}");
    assert!(
        msg.contains(&format!("relicdig auth login {provider}")),
        "401 says how to log in: {msg}"
    );
}

fn assert_not_found(e: Error) {
    let msg = e.to_string();
    assert!(matches!(e, Error::NotFound { .. }), "{msg}");
    assert!(msg.contains("not found"), "{msg}");
    assert!(msg.contains("no access"), "{msg}");
}

mod github {
    use super::*;

    const K: ProviderKind = ProviderKind::Github;

    #[tokio::test]
    async fn device_login_waits_through_pending_and_slow_down() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/login/device/code"))
            .and(body_string_contains("client_id=client-123"))
            .respond_with(ResponseTemplate::new(200).set_body_json(device_start()))
            .expect(1)
            .mount(&server)
            .await;
        // GitHub answers "pending" with HTTP 200.
        mount_polls(
            &server,
            "/login/oauth/access_token",
            200,
            json!({ "access_token": "ghu_new", "expires_in": 28800, "refresh_token": "ghr_new",
                    "refresh_token_expires_in": 15897600, "token_type": "bearer", "scope": "" }),
        )
        .await;
        let (seen, prompt) = recorder();
        let c = client(K, &server)
            .login_device("client-123", &prompt)
            .await
            .unwrap();
        assert_eq!(c.token.expose_secret(), "ghu_new");
        assert_eq!(c.refresh_token.as_ref().unwrap().expose_secret(), "ghr_new");
        assert_eq!(c.client_id.as_deref(), Some("client-123"));
        let left = c.expires_at.unwrap() - rd_git::now_unix();
        assert!((28700..=28800).contains(&left), "{left}");
        assert_eq!(token_polls(&server, "/login/oauth/access_token").await, 3);
        match &seen.lock().unwrap()[0] {
            LoginPrompt::Device { code, uri, .. } => {
                assert_eq!(code, "ABCD-1234");
                assert_eq!(uri, "https://example.test/device");
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_denied_login_says_so() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/login/device/code"))
            .respond_with(ResponseTemplate::new(200).set_body_json(device_start()))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "error": "access_denied" })),
            )
            .mount(&server)
            .await;
        let (_, prompt) = recorder();
        let e = client(K, &server)
            .login_device("client-123", &prompt)
            .await
            .unwrap_err();
        assert!(e.to_string().contains("denied"), "{e}");
    }

    #[tokio::test]
    async fn refresh_swaps_the_tokens() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .and(body_string_contains("grant_type=refresh_token"))
            .and(body_string_contains("refresh_token=ghr_old"))
            .and(body_string_contains("client_id=client-123"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "access_token": "ghu_fresh", "expires_in": 28800, "refresh_token": "ghr_fresh" }),
            ))
            .expect(1)
            .mount(&server)
            .await;
        let gh = client(K, &server);
        let new = gh
            .refresh(&oauth_cred(K, "ghu_old", "ghr_old"))
            .await
            .unwrap();
        assert_eq!(new.token.expose_secret(), "ghu_fresh");
        assert_eq!(new.refresh_token.unwrap().expose_secret(), "ghr_fresh");
        assert_eq!(new.login.as_deref(), Some("me"));
        assert_eq!(
            new.origin,
            Origin::Keychain,
            "stored back where it came from"
        );
    }

    #[tokio::test]
    async fn a_rejected_refresh_asks_for_a_new_login() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "error": "bad_refresh_token" })),
            )
            .mount(&server)
            .await;
        let e = client(K, &server)
            .refresh(&oauth_cred(K, "ghu_old", "ghr_old"))
            .await
            .unwrap_err();
        assert_unauthorized(e, "github");
    }

    #[tokio::test]
    async fn whoami_reads_login_and_scopes() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .and(header("authorization", "Bearer ghp_abc"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "login": "octocat", "name": "The Octocat" }))
                    .insert_header("x-oauth-scopes", "repo, read:org"),
            )
            .mount(&server)
            .await;
        let a = client(K, &server)
            .whoami(&cred(K, "ghp_abc", TokenType::Pat))
            .await
            .unwrap();
        assert_eq!(a.login, "octocat");
        assert_eq!(a.scopes.unwrap(), vec!["repo", "read:org"]);
    }

    #[tokio::test]
    async fn list_repos_follows_link_pages() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/user/repos"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!([{ "full_name": "acme/api", "default_branch": "trunk", "private": false }]),
            ))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/user/repos"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!([{ "full_name": "acme/web", "default_branch": "main", "private": true }]))
                    .insert_header(
                        "link",
                        format!("<{}/user/repos?per_page=100&page=2>; rel=\"next\", <{}/user/repos?per_page=100&page=2>; rel=\"last\"", server.uri(), server.uri()),
                    ),
            )
            .with_priority(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/orgs/acme/repos"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!([{ "full_name": "acme/web" }])),
            )
            .mount(&server)
            .await;
        let gh = client(K, &server);
        let c = cred(K, "ghp_abc", TokenType::Pat);
        let repos = gh.list_repos(&c, &RepoScope::Mine).await.unwrap();
        let names: Vec<_> = repos.iter().map(|r| r.full_name.as_str()).collect();
        assert_eq!(names, ["acme/web", "acme/api"]);
        assert_eq!(repos[0].private, Some(true));
        assert_eq!(repos[1].default_branch.as_deref(), Some("trunk"));
        let org = gh
            .list_repos(&c, &RepoScope::Org("acme".into()))
            .await
            .unwrap();
        assert_eq!(org.len(), 1);
    }

    #[tokio::test]
    async fn resolve_ref_for_branch_tag_and_sha() {
        let server = MockServer::start().await;
        for (r, sha) in [
            ("main", SHA1),
            ("v1.2.0", SHA2),
            (SHA3, SHA3),
            ("feature/x", SHA1),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/repos/acme/web/commits/{r}")))
                .and(header("accept", "application/vnd.github.sha"))
                .respond_with(ResponseTemplate::new(200).set_body_string(sha))
                .mount(&server)
                .await;
        }
        let gh = client(K, &server);
        let c = cred(K, "ghp_abc", TokenType::Pat);
        assert_eq!(
            gh.resolve_ref(&c, "acme/web", "main")
                .await
                .unwrap()
                .as_str(),
            SHA1
        );
        assert_eq!(
            gh.resolve_ref(&c, "acme/web", "v1.2.0")
                .await
                .unwrap()
                .as_str(),
            SHA2
        );
        assert_eq!(
            gh.resolve_ref(&c, "acme/web", SHA3).await.unwrap().as_str(),
            SHA3
        );
        assert_eq!(
            gh.resolve_ref(&c, "acme/web", "feature/x")
                .await
                .unwrap()
                .as_str(),
            SHA1
        );
    }

    #[tokio::test]
    async fn comment_is_created_then_updated_in_place() {
        let server = MockServer::start().await;
        let list = "/repos/acme/web/issues/5/comments";
        Mock::given(method("GET"))
            .and(path(list))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 3, "body": "LGTM", "html_url": "https://h/3" }
            ])))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(list))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 3, "body": "LGTM", "html_url": "https://h/3" },
                { "id": 7, "body": format!("{SUMMARY_MARKER}\nold"), "html_url": "https://h/7" }
            ])))
            .with_priority(2)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(list))
            .and(body_string_contains("relicdig:summary"))
            .respond_with(
                ResponseTemplate::new(201)
                    .set_body_json(json!({ "id": 7, "body": "x", "html_url": "https://h/7" })),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/repos/acme/web/issues/comments/7"))
            .and(body_string_contains("second run"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "id": 7, "body": "x", "html_url": "https://h/7" })),
            )
            .expect(1)
            .mount(&server)
            .await;
        let gh = client(K, &server);
        let c = cred(K, "ghs_ci", TokenType::Ci);
        let pr = PrRef {
            repo: "acme/web".into(),
            number: 5,
        };
        let url1 = gh
            .upsert_pr_comment(&c, &pr, SUMMARY_MARKER, "first run")
            .await
            .unwrap();
        let url2 = gh
            .upsert_pr_comment(&c, &pr, SUMMARY_MARKER, "second run")
            .await
            .unwrap();
        assert_eq!(url1, "https://h/7");
        assert_eq!(url2, url1, "the same comment, updated");
    }

    #[tokio::test]
    async fn status_401_and_404() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .respond_with(
                ResponseTemplate::new(401).set_body_json(json!({ "message": "Bad credentials" })),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/secret/commits/main"))
            .respond_with(
                ResponseTemplate::new(404).set_body_json(json!({ "message": "Not Found" })),
            )
            .mount(&server)
            .await;
        let gh = client(K, &server);
        let c = cred(K, "ghp_abc", TokenType::Pat);
        assert_unauthorized(gh.whoami(&c).await.unwrap_err(), "github");
        assert_not_found(gh.resolve_ref(&c, "acme/secret", "main").await.unwrap_err());
    }

    #[test]
    fn git_header_is_basic_x_access_token() {
        let server_less =
            rd_git::provider(K, Endpoints::for_host(K, None).unwrap(), Options::default()).unwrap();
        let h = server_less.git_auth_header(&cred(K, "ghp_abc", TokenType::Pat));
        // base64("x-access-token:ghp_abc")
        assert_eq!(h.expose_secret(), "Basic eC1hY2Nlc3MtdG9rZW46Z2hwX2FiYw==");
        assert_eq!(
            server_less.clone_url("acme/web"),
            "https://github.com/acme/web.git"
        );
    }
}

mod gitlab {
    use super::*;

    const K: ProviderKind = ProviderKind::Gitlab;

    #[tokio::test]
    async fn device_login_waits_through_pending_and_slow_down() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/authorize_device"))
            .and(body_string_contains("scope=api+read_repository"))
            .respond_with(ResponseTemplate::new(200).set_body_json(device_start()))
            .expect(1)
            .mount(&server)
            .await;
        // GitLab answers "pending" with HTTP 400.
        mount_polls(
            &server,
            "/oauth/token",
            400,
            json!({ "access_token": "gloas-new", "token_type": "Bearer", "expires_in": 7200,
                    "refresh_token": "glrt-new", "scope": "api read_repository", "created_at": 1 }),
        )
        .await;
        let (_, prompt) = recorder();
        let c = client(K, &server)
            .login_device("client-123", &prompt)
            .await
            .unwrap();
        assert_eq!(c.token.expose_secret(), "gloas-new");
        assert_eq!(c.scopes, vec!["api", "read_repository"]);
        assert_eq!(token_polls(&server, "/oauth/token").await, 3);
    }

    #[tokio::test]
    async fn old_gitlab_falls_back_to_pkce_on_a_loopback_redirect() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/authorize_device"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string_contains("grant_type=authorization_code"))
            .and(body_string_contains("code=the-code"))
            .and(body_string_contains("code_verifier="))
            .and(body_string_contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "access_token": "gloas-pkce", "refresh_token": "glrt-pkce", "expires_in": 7200, "scope": "api read_repository" }),
            ))
            .expect(1)
            .mount(&server)
            .await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        // Plays the browser: follows the authorize URL's redirect with a code.
        let prompt = move |p: &LoginPrompt| {
            s2.lock().unwrap().push(p.clone());
            if let LoginPrompt::Browser { url } = p {
                let u = url::Url::parse(url).unwrap();
                let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
                assert_eq!(q["code_challenge_method"], "S256");
                assert_eq!(q["response_type"], "code");
                let redirect = url::Url::parse(&q["redirect_uri"]).unwrap();
                let state = q["state"].clone();
                let port = redirect.port().unwrap();
                std::thread::spawn(move || {
                    use std::io::{Read, Write};
                    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                    write!(
                        s,
                        "GET /callback?code=the-code&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
                    )
                    .unwrap();
                    let mut page = String::new();
                    let _ = s.read_to_string(&mut page);
                    assert!(page.contains("logged in"), "{page}");
                });
            }
        };
        let c = client(K, &server)
            .login_device("client-123", &prompt)
            .await
            .unwrap();
        assert_eq!(c.token.expose_secret(), "gloas-pkce");
        assert!(matches!(
            seen.lock().unwrap()[0],
            LoginPrompt::Browser { .. }
        ));
    }

    #[tokio::test]
    async fn refresh_swaps_the_tokens() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string_contains("grant_type=refresh_token"))
            .and(body_string_contains("refresh_token=glrt-old"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "access_token": "gloas-fresh", "refresh_token": "glrt-fresh", "expires_in": 7200 }),
            ))
            .expect(1)
            .mount(&server)
            .await;
        let new = client(K, &server)
            .refresh(&oauth_cred(K, "gloas-old", "glrt-old"))
            .await
            .unwrap();
        assert_eq!(new.token.expose_secret(), "gloas-fresh");
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string_contains("refresh_token=glrt-used"))
            .respond_with(ResponseTemplate::new(400).set_body_json(
                json!({ "error": "invalid_grant", "error_description": "The provided authorization grant is invalid" }),
            ))
            .mount(&server)
            .await;
        let e = client(K, &server)
            .refresh(&oauth_cred(K, "gloas-old", "glrt-used"))
            .await
            .unwrap_err();
        assert_unauthorized(e, "gitlab");
    }

    #[tokio::test]
    async fn whoami_reads_username_and_access_token_scopes() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/user"))
            .and(header("authorization", "Bearer glpat-abc"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "username": "jdoe", "name": "J Doe" })),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v4/personal_access_tokens/self"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "scopes": ["api", "read_repository"] })),
            )
            .mount(&server)
            .await;
        let a = client(K, &server)
            .whoami(&cred(K, "glpat-abc", TokenType::Pat))
            .await
            .unwrap();
        assert_eq!(a.login, "jdoe");
        assert_eq!(a.scopes.unwrap(), vec!["api", "read_repository"]);
    }

    #[tokio::test]
    async fn list_repos_follows_pages() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "path_with_namespace": "platform/sub/api", "default_branch": "main", "visibility": "internal" }
            ])))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects"))
            .and(query_param("membership", "true"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(
                        json!([{ "path_with_namespace": "platform/web", "visibility": "public" }]),
                    )
                    .insert_header("x-next-page", "2"),
            )
            .with_priority(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v4/groups/platform%2Fsub/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "path_with_namespace": "platform/sub/api" }
            ])))
            .mount(&server)
            .await;
        let gl = client(K, &server);
        let c = cred(K, "glpat-abc", TokenType::Pat);
        let repos = gl.list_repos(&c, &RepoScope::Mine).await.unwrap();
        let names: Vec<_> = repos.iter().map(|r| r.full_name.as_str()).collect();
        assert_eq!(names, ["platform/web", "platform/sub/api"]);
        assert_eq!(repos[0].private, Some(false));
        assert_eq!(repos[1].private, Some(true));
        let group = gl
            .list_repos(&c, &RepoScope::Org("platform/sub".into()))
            .await
            .unwrap();
        assert_eq!(group.len(), 1);
    }

    #[tokio::test]
    async fn resolve_ref_for_branch_tag_and_sha() {
        let server = MockServer::start().await;
        for (r, sha) in [("release%2F2.4", SHA1), ("v2.4.0", SHA2), (SHA3, SHA3)] {
            Mock::given(method("GET"))
                .and(path(format!(
                    "/api/v4/projects/platform%2Fapi/repository/commits/{r}"
                )))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": sha })))
                .mount(&server)
                .await;
        }
        let gl = client(K, &server);
        let c = cred(K, "glpat-abc", TokenType::Pat);
        assert_eq!(
            gl.resolve_ref(&c, "platform/api", "release/2.4")
                .await
                .unwrap()
                .as_str(),
            SHA1
        );
        assert_eq!(
            gl.resolve_ref(&c, "platform/api", "v2.4.0")
                .await
                .unwrap()
                .as_str(),
            SHA2
        );
        assert_eq!(
            gl.resolve_ref(&c, "platform/api", SHA3)
                .await
                .unwrap()
                .as_str(),
            SHA3
        );
    }

    #[tokio::test]
    async fn note_is_created_then_updated_in_place() {
        let server = MockServer::start().await;
        let notes = "/api/v4/projects/platform%2Fapi/merge_requests/9/notes";
        Mock::given(method("GET"))
            .and(path(notes))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 1, "body": format!("{SUMMARY_MARKER} mentioned by the system"), "system": true }
            ])))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(notes))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 1, "body": "system", "system": true },
                { "id": 44, "body": format!("{SUMMARY_MARKER}\nold"), "system": false }
            ])))
            .with_priority(2)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(notes))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(json!({ "id": 44, "body": "x" })),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!("{notes}/44")))
            .and(body_string_contains("second run"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "id": 44, "body": "x" })),
            )
            .expect(1)
            .mount(&server)
            .await;
        let gl = client(K, &server);
        let c = cred(K, "glpat-abc", TokenType::Pat);
        let pr = PrRef {
            repo: "platform/api".into(),
            number: 9,
        };
        let u1 = gl
            .upsert_pr_comment(&c, &pr, SUMMARY_MARKER, "first run")
            .await
            .unwrap();
        let u2 = gl
            .upsert_pr_comment(&c, &pr, SUMMARY_MARKER, "second run")
            .await
            .unwrap();
        assert!(
            u1.ends_with("/platform/api/-/merge_requests/9#note_44"),
            "{u1}"
        );
        assert_eq!(u1, u2);
    }

    #[tokio::test]
    async fn status_401_and_404_and_the_job_token_header() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/user"))
            .respond_with(
                ResponseTemplate::new(401).set_body_json(json!({ "message": "401 Unauthorized" })),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(
                "/api/v4/projects/platform%2Fnope/repository/commits/main",
            ))
            .and(header("job-token", "job-xyz"))
            .respond_with(
                ResponseTemplate::new(404)
                    .set_body_json(json!({ "message": "404 Project Not Found" })),
            )
            .mount(&server)
            .await;
        let gl = client(K, &server);
        assert_unauthorized(
            gl.whoami(&cred(K, "glpat-abc", TokenType::Pat))
                .await
                .unwrap_err(),
            "gitlab",
        );
        assert_not_found(
            gl.resolve_ref(
                &cred(K, "job-xyz", TokenType::CiJob),
                "platform/nope",
                "main",
            )
            .await
            .unwrap_err(),
        );
        let h = gl.git_auth_header(&cred(K, "job-xyz", TokenType::CiJob));
        // base64("gitlab-ci-token:job-xyz")
        assert_eq!(h.expose_secret(), "Basic Z2l0bGFiLWNpLXRva2VuOmpvYi14eXo=");
        let h = gl.git_auth_header(&cred(K, "glpat-abc", TokenType::Pat));
        // base64("oauth2:glpat-abc")
        assert_eq!(h.expose_secret(), "Basic b2F1dGgyOmdscGF0LWFiYw==");
    }
}

mod bitbucket {
    use super::*;

    const K: ProviderKind = ProviderKind::Bitbucket;

    fn api_token() -> Credential {
        let mut c = cred(K, "ATATTsecret", TokenType::Pat);
        c.username = Some("me@acme.io".into());
        c
    }

    #[tokio::test]
    async fn no_device_login_and_no_refresh() {
        let server = MockServer::start().await;
        let bb = client(K, &server);
        let (_, prompt) = recorder();
        let e = bb.login_device("x", &prompt).await.unwrap_err();
        assert!(e.to_string().contains("--with-token"), "{e}");
        let e = bb.refresh(&api_token()).await.unwrap_err();
        assert_unauthorized(e, "bitbucket");
    }

    #[tokio::test]
    async fn whoami_with_email_and_api_token() {
        let server = MockServer::start().await;
        // base64("me@acme.io:ATATTsecret")
        Mock::given(method("GET"))
            .and(path("/2.0/user"))
            .and(header(
                "authorization",
                "Basic bWVAYWNtZS5pbzpBVEFUVHNlY3JldA==",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "username": "jdoe", "display_name": "J Doe", "account_id": "1:2" }),
            ))
            .mount(&server)
            .await;
        let a = client(K, &server).whoami(&api_token()).await.unwrap();
        assert_eq!(a.login, "jdoe");
    }

    #[tokio::test]
    async fn list_repos_by_workspace_follows_next() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/2.0/user/workspaces"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "values": [{ "workspace": { "slug": "acme" } }]
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/2.0/repositories/acme"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "values": [{ "full_name": "acme/api", "is_private": true }]
            })))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/2.0/repositories/acme"))
            .and(query_param("role", "member"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "values": [{ "full_name": "acme/web", "is_private": false, "mainbranch": { "name": "main" } }],
                "next": format!("{}/2.0/repositories/acme?role=member&pagelen=100&page=2", server.uri())
            })))
            .with_priority(2)
            .mount(&server)
            .await;
        let bb = client(K, &server);
        let repos = bb.list_repos(&api_token(), &RepoScope::Mine).await.unwrap();
        let names: Vec<_> = repos.iter().map(|r| r.full_name.as_str()).collect();
        assert_eq!(names, ["acme/web", "acme/api"]);
        assert_eq!(repos[0].default_branch.as_deref(), Some("main"));
        let ws = bb
            .list_repos(&api_token(), &RepoScope::Org("acme".into()))
            .await
            .unwrap();
        assert_eq!(ws.len(), 2);
    }

    #[tokio::test]
    async fn resolve_ref_for_branch_tag_and_sha() {
        let server = MockServer::start().await;
        let base = "/2.0/repositories/acme/web";
        Mock::given(method("GET"))
            .and(path(format!("{base}/refs/branches/main")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "target": { "hash": SHA1 } })),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{base}/refs/branches/v1")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{base}/refs/tags/v1")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "target": { "hash": SHA2 } })),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{base}/commit/{SHA3}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "hash": SHA3 })))
            .mount(&server)
            .await;
        let bb = client(K, &server);
        let c = api_token();
        assert_eq!(
            bb.resolve_ref(&c, "acme/web", "main")
                .await
                .unwrap()
                .as_str(),
            SHA1
        );
        assert_eq!(
            bb.resolve_ref(&c, "acme/web", "v1").await.unwrap().as_str(),
            SHA2
        );
        assert_eq!(
            bb.resolve_ref(&c, "acme/web", SHA3).await.unwrap().as_str(),
            SHA3
        );
    }

    #[tokio::test]
    async fn comment_is_created_then_updated_in_place() {
        let server = MockServer::start().await;
        let list = "/2.0/repositories/acme/web/pullrequests/12/comments";
        Mock::given(method("GET"))
            .and(path(list))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "values": [] })))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(list))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "values": [
                { "id": 5, "content": { "raw": format!("{SUMMARY_MARKER}\nold") }, "deleted": true },
                { "id": 6, "content": { "raw": format!("{SUMMARY_MARKER}\nold") } }
            ] })))
            .with_priority(2)
            .mount(&server)
            .await;
        let created = json!({ "id": 6, "links": { "html": { "href": "https://bitbucket.org/acme/web/pull-requests/12/_/diff#comment-6" } } });
        Mock::given(method("POST"))
            .and(path(list))
            .and(body_string_contains("\"raw\""))
            .respond_with(ResponseTemplate::new(201).set_body_json(created.clone()))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!("{list}/6")))
            .and(body_string_contains("second run"))
            .respond_with(ResponseTemplate::new(200).set_body_json(created))
            .expect(1)
            .mount(&server)
            .await;
        let bb = client(K, &server);
        let pr = PrRef {
            repo: "acme/web".into(),
            number: 12,
        };
        let u1 = bb
            .upsert_pr_comment(&api_token(), &pr, SUMMARY_MARKER, "first run")
            .await
            .unwrap();
        let u2 = bb
            .upsert_pr_comment(&api_token(), &pr, SUMMARY_MARKER, "second run")
            .await
            .unwrap();
        assert!(u1.ends_with("#comment-6"));
        assert_eq!(u1, u2);
    }

    #[tokio::test]
    async fn status_401_and_404() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/2.0/user"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/2.0/repositories/acme/nope/refs/branches/main"))
            .respond_with(ResponseTemplate::new(404).set_body_json(
                json!({ "type": "error", "error": { "message": "Repository not found" } }),
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/2.0/repositories/acme/nope/refs/tags/main"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let bb = client(K, &server);
        assert_unauthorized(bb.whoami(&api_token()).await.unwrap_err(), "bitbucket");
        assert_not_found(
            bb.resolve_ref(&api_token(), "acme/nope", "main")
                .await
                .unwrap_err(),
        );
    }

    #[test]
    fn git_usernames_follow_the_token_kind() {
        let bb =
            rd_git::provider(K, Endpoints::for_host(K, None).unwrap(), Options::default()).unwrap();
        // base64("x-bitbucket-api-token-auth:ATATTsecret")
        assert_eq!(
            bb.git_auth_header(&api_token()).expose_secret(),
            "Basic eC1iaXRidWNrZXQtYXBpLXRva2VuLWF1dGg6QVRBVFRzZWNyZXQ="
        );
        // base64("x-token-auth:ATCTTaccess")
        assert_eq!(
            bb.git_auth_header(&cred(K, "ATCTTaccess", TokenType::Pat))
                .expose_secret(),
            "Basic eC10b2tlbi1hdXRoOkFUQ1RUYWNjZXNz"
        );
    }
}

mod azure {
    use super::*;

    const K: ProviderKind = ProviderKind::Azure;
    const JWT: &str = "eyJ0eXAiOiJKV1QifQ.eyJzdWIiOiJ4In0.c2lnbmF0dXJl";

    #[tokio::test]
    async fn entra_device_code_waits_through_pending_and_slow_down() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/organizations/oauth2/v2.0/devicecode"))
            .and(body_string_contains(
                "499b84ac-1321-427f-aa17-267ca6975798%2F.default",
            ))
            .and(body_string_contains("offline_access"))
            .respond_with(ResponseTemplate::new(200).set_body_json(device_start()))
            .expect(1)
            .mount(&server)
            .await;
        mount_polls(
            &server,
            "/organizations/oauth2/v2.0/token",
            400,
            json!({ "token_type": "Bearer", "scope": "499b84ac-1321-427f-aa17-267ca6975798/user_impersonation",
                    "expires_in": 4153, "access_token": JWT, "refresh_token": "0.AXrefresh" }),
        )
        .await;
        let (_, prompt) = recorder();
        let c = client(K, &server)
            .login_device("client-123", &prompt)
            .await
            .unwrap();
        assert_eq!(c.token.expose_secret(), JWT);
        assert_eq!(c.token_type, TokenType::Oauth);
        assert_eq!(
            token_polls(&server, "/organizations/oauth2/v2.0/token").await,
            3
        );
    }

    #[tokio::test]
    async fn refresh_keeps_the_scope() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/organizations/oauth2/v2.0/token"))
            .and(body_string_contains("grant_type=refresh_token"))
            .and(body_string_contains("refresh_token=0.AXold"))
            .and(body_string_contains("scope=499b84ac"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "access_token": JWT, "expires_in": 3600, "refresh_token": "0.AXnew" }),
            ))
            .expect(1)
            .mount(&server)
            .await;
        let new = client(K, &server)
            .refresh(&oauth_cred(K, "old", "0.AXold"))
            .await
            .unwrap();
        assert_eq!(new.refresh_token.unwrap().expose_secret(), "0.AXnew");
    }

    #[tokio::test]
    async fn whoami_uses_the_profile_and_a_pat_goes_as_basic() {
        let server = MockServer::start().await;
        // base64(":pat123")
        Mock::given(method("GET"))
            .and(path("/vssps/_apis/profile/profiles/me"))
            .and(header("authorization", "Basic OnBhdDEyMw=="))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "u-1", "displayName": "J Doe", "emailAddress": "jdoe@acme.io", "publicAlias": "u-1"
            })))
            .mount(&server)
            .await;
        let a = client(K, &server)
            .whoami(&cred(K, "pat123", TokenType::Pat))
            .await
            .unwrap();
        assert_eq!(a.login, "jdoe@acme.io");
    }

    #[tokio::test]
    async fn list_repos_follows_continuation_tokens_across_organizations() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/vssps/_apis/profile/profiles/me"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "u-1" })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/vssps/_apis/accounts"))
            .and(query_param("memberId", "u-1"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "count": 1, "value": [{ "accountName": "acme" }] })),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/acme/_apis/git/repositories"))
            .and(query_param("continuationToken", "page 2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": [
                { "name": "api", "project": { "name": "Shop" } }
            ] })))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/acme/_apis/git/repositories"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "value": [
                        { "name": "web", "project": { "name": "Shop", "visibility": "private" }, "defaultBranch": "refs/heads/main" }
                    ] }))
                    .insert_header("x-ms-continuationtoken", "page 2"),
            )
            .with_priority(2)
            .mount(&server)
            .await;
        let az = client(K, &server);
        let c = cred(K, JWT, TokenType::Oauth);
        let repos = az.list_repos(&c, &RepoScope::Mine).await.unwrap();
        let names: Vec<_> = repos.iter().map(|r| r.full_name.as_str()).collect();
        assert_eq!(names, ["acme/Shop/web", "acme/Shop/api"]);
        assert_eq!(repos[0].default_branch.as_deref(), Some("main"));
        assert_eq!(repos[0].private, Some(true));
    }

    #[tokio::test]
    async fn resolve_ref_for_branch_tag_and_sha() {
        let server = MockServer::start().await;
        let base = "/acme/My%20Shop/_apis/git/repositories/web";
        Mock::given(method("GET"))
            .and(path(format!("{base}/refs")))
            .and(query_param("filter", "heads/main"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": [
                { "name": "refs/heads/main-old", "objectId": SHA3 },
                { "name": "refs/heads/main", "objectId": SHA1 }
            ] })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{base}/refs")))
            .and(query_param("filter", "tags/v1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": [
                { "name": "refs/tags/v1", "objectId": SHA3, "peeledObjectId": SHA2 }
            ] })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{base}/refs")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": [] })))
            .with_priority(9)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{base}/commits/{SHA3}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "commitId": SHA3 })))
            .mount(&server)
            .await;
        let az = client(K, &server);
        let c = cred(K, JWT, TokenType::Oauth);
        let repo = "acme/My Shop/web";
        assert_eq!(
            az.resolve_ref(&c, repo, "main").await.unwrap().as_str(),
            SHA1
        );
        assert_eq!(
            az.resolve_ref(&c, repo, "v1").await.unwrap().as_str(),
            SHA2,
            "an annotated tag is peeled"
        );
        assert_eq!(az.resolve_ref(&c, repo, SHA3).await.unwrap().as_str(), SHA3);
    }

    #[tokio::test]
    async fn thread_is_created_then_its_first_comment_updated() {
        let server = MockServer::start().await;
        let threads = "/acme/Shop/_apis/git/repositories/web/pullRequests/3/threads";
        Mock::given(method("GET"))
            .and(path(threads))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": [
                { "id": 2, "comments": [{ "id": 1, "content": "Policy: build passed" }] }
            ] })))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(threads))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": [
                { "id": 2, "comments": [{ "id": 1, "content": "Policy: build passed" }] },
                { "id": 11, "comments": [{ "id": 1, "content": format!("{SUMMARY_MARKER}\nold") }, { "id": 2, "content": "reply" }] }
            ] })))
            .with_priority(2)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(threads))
            .and(body_string_contains("\"status\":\"closed\""))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "id": 11, "comments": [] })),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("{threads}/11/comments/1")))
            .and(body_string_contains("second run"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 1 })))
            .expect(1)
            .mount(&server)
            .await;
        let az = client(K, &server);
        let c = cred(K, "sys-token", TokenType::Ci);
        let pr = PrRef {
            repo: "acme/Shop/web".into(),
            number: 3,
        };
        let u1 = az
            .upsert_pr_comment(&c, &pr, SUMMARY_MARKER, "first run")
            .await
            .unwrap();
        let u2 = az
            .upsert_pr_comment(&c, &pr, SUMMARY_MARKER, "second run")
            .await
            .unwrap();
        assert!(
            u1.ends_with("/acme/Shop/_git/web/pullrequest/3?discussionId=11"),
            "{u1}"
        );
        assert_eq!(u1, u2);
    }

    #[tokio::test]
    async fn status_401_and_404() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/vssps/_apis/profile/profiles/me"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/acme/Shop/_apis/git/repositories/nope/refs"))
            .respond_with(
                ResponseTemplate::new(404).set_body_json(
                    json!({ "message": "TF401019: The Git repository does not exist" }),
                ),
            )
            .mount(&server)
            .await;
        let az = client(K, &server);
        let c = cred(K, JWT, TokenType::Oauth);
        assert_unauthorized(az.whoami(&c).await.unwrap_err(), "azure");
        assert_not_found(
            az.resolve_ref(&c, "acme/Shop/nope", "main")
                .await
                .unwrap_err(),
        );
    }

    #[test]
    fn git_header_bearer_for_entra_basic_for_pat() {
        let az =
            rd_git::provider(K, Endpoints::for_host(K, None).unwrap(), Options::default()).unwrap();
        assert_eq!(
            az.git_auth_header(&cred(K, JWT, TokenType::Oauth))
                .expose_secret(),
            format!("Bearer {JWT}")
        );
        assert_eq!(
            az.git_auth_header(&cred(K, "pat123", TokenType::Pat))
                .expose_secret(),
            "Basic OnBhdDEyMw=="
        );
        assert_eq!(
            az.clone_url("acme/My Shop/web"),
            "https://dev.azure.com/acme/My%20Shop/_git/web"
        );
    }
}
