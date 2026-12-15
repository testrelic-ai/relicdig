// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `relicdig repos list` and `relicdig sources sync`.

use anyhow::Result;
use rd_git::{RepoScope, TokenType};
use serde_json::json;

use crate::cli::{Global, ProviderArg};
use crate::exit::{Code, fail};
use crate::gitsrc::{self, kind_arg};
use crate::output::Out;
use crate::project::Project;

pub async fn list(
    provider: ProviderArg,
    org: Option<&str>,
    host: Option<&str>,
    out: &Out,
) -> Result<Code> {
    let kind = kind_arg(provider);
    let client = gitsrc::client(kind, host)?;
    let store = gitsrc::store()?;
    let Some(cred) = gitsrc::credential(&store, client.as_ref()).await? else {
        return Err(rd_git::Error::NoCredential {
            kind,
            host: client.endpoints().host.clone(),
        }
        .into());
    };
    if cred.token_type == TokenType::CiJob {
        return Err(fail(
            Code::Environment,
            "CI_JOB_TOKEN can clone but cannot list repositories; set RELICDIG_GITLAB_TOKEN",
        ));
    }
    let scope = match org {
        Some(o) => RepoScope::Org(o.to_string()),
        None => RepoScope::Mine,
    };
    let repos = client.list_repos(&cred, &scope).await?;
    let width = repos.iter().map(|r| r.full_name.len()).max().unwrap_or(0);
    for r in &repos {
        out.event(
            "repo",
            json!({ "provider": kind.as_str(), "repo": r.full_name, "default_branch": r.default_branch, "private": r.private }),
        );
        out.result(&format!(
            "{:<width$}  {:<12} {}",
            r.full_name,
            r.default_branch.as_deref().unwrap_or("-"),
            match r.private {
                Some(true) => "private",
                Some(false) => "public",
                None => "",
            }
        ));
    }
    if !out.quiet {
        let n = repos.len();
        out.line(&format!(
            "{n} {} on {}",
            if n == 1 { "repository" } else { "repositories" },
            client.endpoints().host
        ));
    }
    Ok(Code::Success)
}

pub async fn sync(global: &Global, out: &Out) -> Result<Code> {
    let project = Project::load(global, out, &[]).await?;
    if project.git.is_empty() {
        out.result(&format!(
            "No Git sources in {}; nothing to sync.",
            project.cfg.file.display()
        ));
        return Ok(Code::Success);
    }
    for s in project.source_infos() {
        if s.commit.is_none() {
            continue;
        }
        out.event(
            "source_resolved",
            serde_json::to_value(&s).unwrap_or_default(),
        );
    }
    for (name, r) in &project.git {
        out.result(&format!(
            "{name}  {} {}@{}  {}  {}",
            r.provider,
            r.repo,
            r.git_ref.as_deref().unwrap_or("HEAD"),
            r.commit,
            r.dir.display()
        ));
    }
    Ok(Code::Success)
}
