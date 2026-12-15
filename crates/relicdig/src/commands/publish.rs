// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `relicdig publish`: post the run's summary on the pull or merge request
//! the CI job runs for, and edit that same comment on later runs.

use anyhow::Result;
use rd_publish::{Change, MARKER, ci};
use serde_json::json;

use crate::cli::{Global, PublishArgs};
use crate::exit::{Code, fail};
use crate::gitsrc;
use crate::output::Out;
use crate::project::Project;

/// The pull request to post on: the CI system's, else the current
/// repository's `origin` remote with `--pr`.
fn context(args: &PublishArgs) -> Result<ci::Context> {
    let lookup = |k: &str| std::env::var(k).ok();
    let mut ctx = match ci::detect(&lookup) {
        Some(c) => c,
        None => {
            let cwd = std::env::current_dir()?;
            let remote = std::process::Command::new("git")
                .arg("-C")
                .arg(&cwd)
                .args(["remote", "get-url", "origin"])
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
            remote.as_deref().and_then(ci::from_remote).ok_or_else(|| {
                fail(
                    Code::Usage,
                    "not in a CI system RelicDig knows (GitHub Actions, GitLab CI, Bitbucket Pipelines, Azure Pipelines), and `origin` is not a GitHub, GitLab, Bitbucket or Azure DevOps repository",
                )
            })?
        }
    };
    if let Some(n) = args.pr {
        ctx.pr = Some(n);
    }
    if ctx.pr.is_none() {
        return Err(fail(
            Code::Usage,
            format!(
                "no pull or merge request number: this {} job is not for one; pass --pr N",
                ctx.ci
            ),
        ));
    }
    Ok(ctx)
}

/// The change sections, from the diff between the target branch and HEAD.
fn change(
    project: &Project,
    results: &rd_model::Results,
    ctx: &ci::Context,
    base: Option<&str>,
) -> Change {
    let Some(base) = base else {
        return Change {
            note: Some(
                "The target branch is unknown here (pass --base), so changed code is not listed."
                    .into(),
            ),
            ..Change::default()
        };
    };
    let changes = match crate::changes::collect(project, base, None) {
        Ok(c) => c,
        Err(e) => {
            return Change {
                note: Some(format!(
                    "Changed code is not listed: {e:#}. In CI, fetch the target branch before `relicdig publish` (for example `git fetch origin {}`).",
                    base.trim_start_matches("origin/")
                )),
                ..Change::default()
            };
        }
    };
    let im = rd_publish::impact::compute(results, &changes.files, base, "HEAD");
    // Link only files in the repository the pull request belongs to.
    let here = std::env::current_dir()
        .ok()
        .and_then(|d| crate::changes::repo_root(&d));
    let sha = here
        .as_ref()
        .and_then(|r| changes.heads.get(r).cloned())
        .or_else(|| ctx.head_sha.clone());
    let link = |path: &str, line: u32| -> Option<String> {
        let sha = sha.as_deref()?;
        here.as_ref()?;
        Some(ci::blob_link(ctx, sha, path, line))
    };
    rd_publish::change_section(&im, &link)
}

pub async fn run(global: &Global, args: &PublishArgs, out: &Out) -> Result<Code> {
    let project = Project::load(global, out, &[]).await?;
    let (results, _) = crate::commands::impact::load_run(&project, args.run.as_deref())?;
    let ctx = context(args)?;
    let base = args
        .base
        .clone()
        .or_else(|| ctx.base_branch.as_ref().map(|b| format!("origin/{b}")));
    let change = change(&project, &results, &ctx, base.as_deref());
    let url = std::env::var("RELICDIG_REPORT_URL")
        .ok()
        .filter(|u| !u.is_empty());
    let body = rd_report::markdown::render_comment(&results, url.as_deref(), Some(&change));
    let pr = ctx.pr.unwrap_or_default();
    if args.dry_run {
        println!("{body}");
        out.event(
            "publish",
            json!({ "dry_run": true, "provider": ctx.provider.as_str(), "repo": ctx.repo, "pr": pr }),
        );
        return Ok(Code::Success);
    }
    let provider = gitsrc::client(ctx.provider, Some(&ctx.host))?;
    let store = gitsrc::store()?;
    let Some(cred) = gitsrc::credential(&store, provider.as_ref()).await? else {
        let var = match ctx.provider {
            rd_git::ProviderKind::Github => {
                "GITHUB_TOKEN (with pull-requests: write) or RELICDIG_GITHUB_TOKEN"
            }
            rd_git::ProviderKind::Gitlab => {
                "RELICDIG_GITLAB_TOKEN (CI_JOB_TOKEN cannot post notes)"
            }
            rd_git::ProviderKind::Bitbucket => {
                "RELICDIG_BITBUCKET_TOKEN (and RELICDIG_BITBUCKET_EMAIL for an API token)"
            }
            rd_git::ProviderKind::Azure => "SYSTEM_ACCESSTOKEN or RELICDIG_AZURE_TOKEN",
        };
        return Err(fail(
            Code::Environment,
            format!(
                "no {} credential for {}: set {var}, or run `relicdig auth login`",
                ctx.provider, ctx.host
            ),
        ));
    };
    let pr_ref = rd_git::PrRef {
        repo: ctx.repo.clone(),
        number: pr,
    };
    let link = provider
        .upsert_pr_comment(&cred, &pr_ref, MARKER, &body)
        .await
        .map_err(|e| {
            fail(
                Code::Environment,
                format!("cannot post on {} #{pr}: {e}", ctx.repo),
            )
        })?;
    out.result(&format!(
        "published the summary on {} #{pr}: {link}",
        ctx.repo
    ));
    out.event(
        "publish",
        json!({ "provider": ctx.provider.as_str(), "repo": ctx.repo, "pr": pr, "url": link }),
    );
    Ok(Code::Success)
}
