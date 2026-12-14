// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Live smoke tests against the real providers, run nightly by
//! `.github/workflows/live.yml`. They do nothing unless
//! `RELICDIG_LIVE_TESTS=1`, and each provider skips itself (with a message)
//! when its variables are missing:
//!
//! | Variable | Meaning |
//! | --- | --- |
//! | `RELICDIG_LIVE_<P>_TOKEN` | a token with read access and pull-request comments |
//! | `RELICDIG_LIVE_<P>_REPO` | a private repository (`owner/name`; Azure `org/project/repo`) |
//! | `RELICDIG_LIVE_<P>_REF` | a branch or tag in it (default `main`) |
//! | `RELICDIG_LIVE_<P>_PR` | an open pull or merge request in it |
//! | `RELICDIG_LIVE_<P>_HOST` | GitHub Enterprise Server or self-managed GitLab only |
//! | `RELICDIG_LIVE_BITBUCKET_EMAIL` | the Atlassian account email for a Bitbucket API token |
//!
//! `<P>` is `GITHUB`, `GITLAB`, `BITBUCKET` or `AZURE`.

use rd_git::{Credential, Endpoints, Options, Origin, PrRef, ProviderKind, RepoScope, TokenType};
use secrecy::SecretString;

/// The comment marker the smoke test owns, so it never touches a real summary.
const MARKER: &str = "<!-- relicdig:live-smoke -->";

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

async fn smoke(kind: ProviderKind) {
    if var("RELICDIG_LIVE_TESTS").as_deref() != Some("1") {
        eprintln!("skipping {kind}: set RELICDIG_LIVE_TESTS=1 to run live tests");
        return;
    }
    let p = kind.env_name();
    let (Some(token), Some(repo)) = (
        var(&format!("RELICDIG_LIVE_{p}_TOKEN")),
        var(&format!("RELICDIG_LIVE_{p}_REPO")),
    ) else {
        eprintln!(
            "skipping {kind}: RELICDIG_LIVE_{p}_TOKEN and RELICDIG_LIVE_{p}_REPO are not both set"
        );
        return;
    };
    let host = var(&format!("RELICDIG_LIVE_{p}_HOST"));
    let git_ref = var(&format!("RELICDIG_LIVE_{p}_REF")).unwrap_or_else(|| "main".into());
    let ep = Endpoints::for_host(kind, host.as_deref()).unwrap();
    let token_type = match kind {
        ProviderKind::Azure if rd_git::azure::is_jwt(&token) => TokenType::Ci,
        _ => TokenType::Pat,
    };
    let mut cred = Credential::from_token(
        kind,
        &ep.host,
        SecretString::from(token),
        token_type,
        Origin::Env(format!("RELICDIG_LIVE_{p}_TOKEN")),
    );
    if kind == ProviderKind::Bitbucket {
        cred.username = var("RELICDIG_LIVE_BITBUCKET_EMAIL");
    }
    let client = rd_git::provider(kind, ep, Options::default()).unwrap();

    let me = client.whoami(&cred).await.expect("whoami");
    eprintln!("{kind}: logged in as {}", me.login);

    let sha = client
        .resolve_ref(&cred, &repo, &git_ref)
        .await
        .expect("resolve_ref");
    eprintln!("{kind}: {repo}@{git_ref} = {sha}");
    // The same commit by its own SHA.
    let again = client
        .resolve_ref(&cred, &repo, sha.as_str())
        .await
        .expect("resolve_ref by SHA");
    assert_eq!(again, sha);

    // Listing is best effort: a token scoped to one repository may not list.
    match client.list_repos(&cred, &RepoScope::Mine).await {
        Ok(r) => eprintln!("{kind}: lists {} repositories", r.len()),
        Err(e) => eprintln!("{kind}: listing repositories failed (allowed): {e}"),
    }

    let Some(pr) = var(&format!("RELICDIG_LIVE_{p}_PR")).and_then(|n| n.parse().ok()) else {
        eprintln!("skipping the {kind} comment: RELICDIG_LIVE_{p}_PR is not set");
        return;
    };
    let pr = PrRef { repo, number: pr };
    let stamp = time::OffsetDateTime::now_utc().unix_timestamp();
    let first = client
        .upsert_pr_comment(
            &cred,
            &pr,
            MARKER,
            &format!("RelicDig live smoke test, run {stamp}."),
        )
        .await
        .expect("create or update the comment");
    let second = client
        .upsert_pr_comment(
            &cred,
            &pr,
            MARKER,
            &format!("RelicDig live smoke test, run {stamp}, updated in place."),
        )
        .await
        .expect("update the comment");
    assert_eq!(first, second, "the second call updates the same comment");
    eprintln!("{kind}: comment {second}");
}

#[tokio::test]
async fn github_live() {
    smoke(ProviderKind::Github).await;
}

#[tokio::test]
async fn gitlab_live() {
    smoke(ProviderKind::Gitlab).await;
}

#[tokio::test]
async fn bitbucket_live() {
    smoke(ProviderKind::Bitbucket).await;
}

#[tokio::test]
async fn azure_live() {
    smoke(ProviderKind::Azure).await;
}
