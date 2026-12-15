// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The pull or merge request a CI job runs for, from the CI system's
//! environment, or from a Git remote outside CI.

use rd_git::ProviderKind;

/// Where to post, and what the change is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    /// `github-actions`, `gitlab-ci`, `bitbucket-pipelines`, `azure-pipelines`, or `local`.
    pub ci: &'static str,
    pub provider: ProviderKind,
    /// Credential host, e.g. `github.com`.
    pub host: String,
    /// Web origin for links, e.g. `https://github.com` or `https://dev.azure.com/acme`.
    pub web: String,
    /// `owner/name`; GitLab `group/sub/project`; Azure `org/project/repo`.
    pub repo: String,
    pub pr: Option<u64>,
    /// The branch the change goes into, when the CI system says.
    pub base_branch: Option<String>,
    /// The commit under test, for links.
    pub head_sha: Option<String>,
}

type Lookup<'a> = &'a dyn Fn(&str) -> Option<String>;

fn get(lookup: Lookup<'_>, k: &str) -> Option<String> {
    lookup(k)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn host_of(url: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(String::from))
}

/// The CI context, if this runs in a CI system RelicDig knows.
pub fn detect(lookup: Lookup<'_>) -> Option<Context> {
    if get(lookup, "GITHUB_ACTIONS").as_deref() == Some("true") {
        let server =
            get(lookup, "GITHUB_SERVER_URL").unwrap_or_else(|| "https://github.com".into());
        let event: serde_json::Value = get(lookup, "GITHUB_EVENT_PATH")
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let pr = event["pull_request"]["number"]
            .as_u64()
            .or_else(|| event["number"].as_u64())
            .or_else(|| {
                event["issue"]["pull_request"]
                    .is_object()
                    .then(|| event["issue"]["number"].as_u64())
                    .flatten()
            });
        return Some(Context {
            ci: "github-actions",
            provider: ProviderKind::Github,
            host: host_of(&server).unwrap_or_else(|| "github.com".into()),
            web: server.trim_end_matches('/').to_string(),
            repo: get(lookup, "GITHUB_REPOSITORY")?,
            pr,
            base_branch: get(lookup, "GITHUB_BASE_REF"),
            head_sha: event["pull_request"]["head"]["sha"]
                .as_str()
                .map(String::from)
                .or_else(|| get(lookup, "GITHUB_SHA")),
        });
    }
    if get(lookup, "GITLAB_CI").is_some() {
        let server = get(lookup, "CI_SERVER_URL").unwrap_or_else(|| "https://gitlab.com".into());
        return Some(Context {
            ci: "gitlab-ci",
            provider: ProviderKind::Gitlab,
            host: get(lookup, "CI_SERVER_HOST")
                .or_else(|| host_of(&server))
                .unwrap_or_else(|| "gitlab.com".into()),
            web: server.trim_end_matches('/').to_string(),
            repo: get(lookup, "CI_PROJECT_PATH").or_else(|| get(lookup, "CI_PROJECT_ID"))?,
            pr: get(lookup, "CI_MERGE_REQUEST_IID").and_then(|n| n.parse().ok()),
            base_branch: get(lookup, "CI_MERGE_REQUEST_TARGET_BRANCH_NAME"),
            head_sha: get(lookup, "CI_MERGE_REQUEST_SOURCE_BRANCH_SHA")
                .or_else(|| get(lookup, "CI_COMMIT_SHA")),
        });
    }
    if let (Some(ws), Some(slug)) = (
        get(lookup, "BITBUCKET_WORKSPACE"),
        get(lookup, "BITBUCKET_REPO_SLUG"),
    ) {
        return Some(Context {
            ci: "bitbucket-pipelines",
            provider: ProviderKind::Bitbucket,
            host: "bitbucket.org".into(),
            web: "https://bitbucket.org".into(),
            repo: format!("{ws}/{slug}"),
            pr: get(lookup, "BITBUCKET_PR_ID").and_then(|n| n.parse().ok()),
            base_branch: get(lookup, "BITBUCKET_PR_DESTINATION_BRANCH"),
            head_sha: get(lookup, "BITBUCKET_COMMIT"),
        });
    }
    if get(lookup, "TF_BUILD").is_some_and(|v| v.eq_ignore_ascii_case("true"))
        || get(lookup, "SYSTEM_COLLECTIONURI").is_some()
    {
        let collection = get(lookup, "SYSTEM_COLLECTIONURI")?;
        let org = azure_org(&collection)?;
        let project = get(lookup, "SYSTEM_TEAMPROJECT")?;
        let repo = get(lookup, "BUILD_REPOSITORY_NAME")?;
        return Some(Context {
            ci: "azure-pipelines",
            provider: ProviderKind::Azure,
            host: "dev.azure.com".into(),
            web: format!("https://dev.azure.com/{org}"),
            repo: format!("{org}/{project}/{repo}"),
            pr: get(lookup, "SYSTEM_PULLREQUEST_PULLREQUESTID").and_then(|n| n.parse().ok()),
            base_branch: get(lookup, "SYSTEM_PULLREQUEST_TARGETBRANCH")
                .map(|b| b.trim_start_matches("refs/heads/").to_string()),
            head_sha: get(lookup, "SYSTEM_PULLREQUEST_SOURCECOMMITID")
                .or_else(|| get(lookup, "BUILD_SOURCEVERSION")),
        });
    }
    None
}

/// `https://dev.azure.com/acme/` or `https://acme.visualstudio.com/` -> `acme`.
fn azure_org(collection: &str) -> Option<String> {
    let u = url::Url::parse(collection).ok()?;
    let host = u.host_str()?;
    if host == "dev.azure.com" {
        return u.path_segments()?.find(|s| !s.is_empty()).map(String::from);
    }
    host.strip_suffix(".visualstudio.com").map(String::from)
}

/// The provider and repository a Git remote URL points at (cloud hosts only;
/// self-hosted servers need the CI system or a Git source in the config).
pub fn from_remote(url: &str) -> Option<Context> {
    let url = url.trim();
    // scp-like: git@host:path
    let (host, path) = if let Some(rest) = url.strip_prefix("git@") {
        let (h, p) = rest.split_once(':')?;
        (h.to_string(), p.to_string())
    } else {
        let u = url::Url::parse(url).ok()?;
        (
            u.host_str()?.to_string(),
            u.path().trim_start_matches('/').to_string(),
        )
    };
    let path = path
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_string();
    let (provider, repo, web, cred_host) = match host.as_str() {
        "github.com" => (
            ProviderKind::Github,
            path,
            "https://github.com".to_string(),
            host.clone(),
        ),
        "gitlab.com" => (
            ProviderKind::Gitlab,
            path,
            "https://gitlab.com".to_string(),
            host.clone(),
        ),
        "bitbucket.org" => (
            ProviderKind::Bitbucket,
            path,
            "https://bitbucket.org".to_string(),
            host.clone(),
        ),
        "dev.azure.com" | "ssh.dev.azure.com" => {
            // https: org/project/_git/repo; ssh: v3/org/project/repo
            let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
            let (org, project, repo) = match segs.as_slice() {
                ["v3", org, project, repo] => (*org, *project, *repo),
                [org, project, "_git", repo] => (*org, *project, *repo),
                _ => return None,
            };
            (
                ProviderKind::Azure,
                format!("{org}/{project}/{repo}"),
                format!("https://dev.azure.com/{org}"),
                "dev.azure.com".to_string(),
            )
        }
        h if h.ends_with(".visualstudio.com") => {
            let org = h.trim_end_matches(".visualstudio.com");
            let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
            let (project, repo) = match segs.as_slice() {
                [project, "_git", repo] => (*project, *repo),
                [_collection, project, "_git", repo] => (*project, *repo),
                _ => return None,
            };
            (
                ProviderKind::Azure,
                format!("{org}/{project}/{repo}"),
                format!("https://dev.azure.com/{org}"),
                "dev.azure.com".to_string(),
            )
        }
        _ => return None,
    };
    Some(Context {
        ci: "local",
        provider,
        host: cred_host,
        web,
        repo,
        pr: None,
        base_branch: None,
        head_sha: None,
    })
}

fn path_enc(p: &str) -> String {
    p.split('/').map(rd_git::enc).collect::<Vec<_>>().join("/")
}

/// A link to `path` at `line` in the commit `sha`.
pub fn blob_link(ctx: &Context, sha: &str, path: &str, line: u32) -> String {
    let p = path_enc(path);
    match ctx.provider {
        ProviderKind::Github => format!("{}/{}/blob/{sha}/{p}#L{line}", ctx.web, ctx.repo),
        ProviderKind::Gitlab => format!("{}/{}/-/blob/{sha}/{p}#L{line}", ctx.web, ctx.repo),
        ProviderKind::Bitbucket => {
            format!("{}/{}/src/{sha}/{p}#lines-{line}", ctx.web, ctx.repo)
        }
        ProviderKind::Azure => {
            let mut parts = ctx.repo.splitn(3, '/');
            let (_org, project, repo) = (parts.next(), parts.next(), parts.next());
            format!(
                "{}/{}/_git/{}?path=/{p}&version=GC{sha}&line={line}&lineEnd={line}&lineStartColumn=1&lineEndColumn=1",
                ctx.web,
                rd_git::enc(project.unwrap_or_default()),
                rd_git::enc(repo.unwrap_or_default())
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn github_actions_pull_request() {
        let dir = tempfile::tempdir().unwrap();
        let event = dir.path().join("event.json");
        std::fs::write(
            &event,
            r#"{"pull_request":{"number":42,"head":{"sha":"abc123"}}}"#,
        )
        .unwrap();
        let e = env(&[
            ("GITHUB_ACTIONS", "true"),
            ("GITHUB_REPOSITORY", "acme/web"),
            ("GITHUB_SERVER_URL", "https://github.com"),
            ("GITHUB_BASE_REF", "main"),
            ("GITHUB_EVENT_PATH", event.to_str().unwrap()),
        ]);
        let c = detect(&|k| e.get(k).cloned()).unwrap();
        assert_eq!(c.provider, ProviderKind::Github);
        assert_eq!(
            (c.repo.as_str(), c.pr, c.host.as_str()),
            ("acme/web", Some(42), "github.com")
        );
        assert_eq!(c.base_branch.as_deref(), Some("main"));
        assert_eq!(c.head_sha.as_deref(), Some("abc123"));
        assert_eq!(
            blob_link(&c, "abc123", "src/a b.js", 7),
            "https://github.com/acme/web/blob/abc123/src/a%20b.js#L7"
        );
    }

    #[test]
    fn gitlab_bitbucket_and_azure() {
        let e = env(&[
            ("GITLAB_CI", "true"),
            ("CI_SERVER_URL", "https://gitlab.acme.io"),
            ("CI_PROJECT_PATH", "platform/api"),
            ("CI_MERGE_REQUEST_IID", "7"),
            ("CI_MERGE_REQUEST_TARGET_BRANCH_NAME", "main"),
            ("CI_COMMIT_SHA", "f00"),
        ]);
        let c = detect(&|k| e.get(k).cloned()).unwrap();
        assert_eq!(
            (c.provider, c.host.as_str(), c.pr),
            (ProviderKind::Gitlab, "gitlab.acme.io", Some(7))
        );
        assert_eq!(
            blob_link(&c, "f00", "src/a.ts", 3),
            "https://gitlab.acme.io/platform/api/-/blob/f00/src/a.ts#L3"
        );

        let e = env(&[
            ("BITBUCKET_WORKSPACE", "acme"),
            ("BITBUCKET_REPO_SLUG", "web"),
            ("BITBUCKET_PR_ID", "3"),
            ("BITBUCKET_COMMIT", "c0ffee"),
        ]);
        let c = detect(&|k| e.get(k).cloned()).unwrap();
        assert_eq!(
            (c.provider, c.repo.as_str(), c.pr),
            (ProviderKind::Bitbucket, "acme/web", Some(3))
        );
        assert_eq!(
            blob_link(&c, "c0ffee", "a.js", 2),
            "https://bitbucket.org/acme/web/src/c0ffee/a.js#lines-2"
        );

        let e = env(&[
            ("TF_BUILD", "True"),
            ("SYSTEM_COLLECTIONURI", "https://dev.azure.com/acme/"),
            ("SYSTEM_TEAMPROJECT", "Shop"),
            ("BUILD_REPOSITORY_NAME", "web"),
            ("SYSTEM_PULLREQUEST_PULLREQUESTID", "11"),
            ("SYSTEM_PULLREQUEST_TARGETBRANCH", "refs/heads/main"),
        ]);
        let c = detect(&|k| e.get(k).cloned()).unwrap();
        assert_eq!(
            (c.provider, c.repo.as_str(), c.pr),
            (ProviderKind::Azure, "acme/Shop/web", Some(11))
        );
        assert_eq!(c.base_branch.as_deref(), Some("main"));
        assert!(
            blob_link(&c, "s", "a.js", 4).starts_with(
                "https://dev.azure.com/acme/Shop/_git/web?path=/a.js&version=GCs&line=4"
            )
        );
        assert!(detect(&|_| None).is_none());
    }

    #[test]
    fn remotes() {
        let c = from_remote("git@github.com:acme/web.git").unwrap();
        assert_eq!(
            (c.provider, c.repo.as_str()),
            (ProviderKind::Github, "acme/web")
        );
        let c = from_remote("https://gitlab.com/group/sub/proj.git").unwrap();
        assert_eq!(c.repo, "group/sub/proj");
        let c = from_remote("https://acme@dev.azure.com/acme/Shop/_git/web").unwrap();
        assert_eq!(
            (c.provider, c.repo.as_str()),
            (ProviderKind::Azure, "acme/Shop/web")
        );
        let c = from_remote("git@ssh.dev.azure.com:v3/acme/Shop/web").unwrap();
        assert_eq!(c.repo, "acme/Shop/web");
        assert!(from_remote("https://git.example.com/a/b").is_none());
    }
}
