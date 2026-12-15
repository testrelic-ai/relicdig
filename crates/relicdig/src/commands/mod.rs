// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! Command dispatch.

mod about;
mod auth;
mod cache;
mod doctor;
pub mod impact;
mod init;
mod publish;
pub mod report;
mod repos;
mod run;
mod scan;
mod suggest;

use anyhow::Result;
use clap::CommandFactory;

pub use run::now_rfc3339;

use crate::cli::{AuthCommand, CacheCommand, Cli, Command, ReposCommand, SourcesCommand};
use crate::exit::Code;
use crate::output::Out;

/// "1 file", "3 files": a count with its noun in the right number.
pub fn count(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

pub async fn dispatch(cli: Cli, out: &Out) -> Result<Code> {
    match cli.command {
        Command::About => about::run(out),
        Command::Init(args) => init::run(&cli.global, &args, out).await,
        Command::Scan => scan::run(&cli.global, out).await,
        Command::Completions { shell } => {
            let mut cmd = Cli::command();
            clap_complete::generate(shell, &mut cmd, "relicdig", &mut std::io::stdout());
            Ok(Code::Success)
        }
        Command::Schema => {
            print!("{}", rd_model::json_schema_string());
            Ok(Code::Success)
        }
        Command::Run(args) => run::run(&cli.global, &args, out).await,
        Command::Report(args) => report::run(&cli.global, &args, out),
        Command::Suggest(args) => suggest::run(&cli.global, &args, out).await,
        Command::Serve(args) => run::serve(&cli.global, &args, out).await,
        Command::Impact(args) => impact::run(&cli.global, &args, out).await,
        Command::Publish(args) => publish::run(&cli.global, &args, out).await,
        Command::Auth(AuthCommand::Login {
            provider,
            host,
            with_token,
            client_id,
            insecure_storage,
        }) => {
            auth::login(
                provider,
                host.as_deref(),
                with_token,
                client_id.as_deref(),
                insecure_storage,
                out,
            )
            .await
        }
        Command::Auth(AuthCommand::Status) => auth::status(out),
        Command::Auth(AuthCommand::Logout { provider, host }) => {
            auth::logout(provider, host.as_deref(), out)
        }
        Command::Repos(ReposCommand::List {
            provider,
            org,
            host,
        }) => repos::list(provider, org.as_deref(), host.as_deref(), out).await,
        Command::Sources(SourcesCommand::Sync) => repos::sync(&cli.global, out).await,
        Command::Cache(CacheCommand::Clean { repos, runs, keep }) => {
            cache::clean(&cli.global, repos, runs, keep, out)
        }
        Command::Doctor(args) => doctor::run(&cli.global, &args, out).await,
    }
}
