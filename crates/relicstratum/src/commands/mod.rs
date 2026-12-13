// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! Command dispatch.

mod about;
mod init;
pub mod report;
mod run;
mod scan;
mod suggest;

use anyhow::Result;
use clap::CommandFactory;

use crate::cli::{AuthCommand, CacheCommand, Cli, Command, ReposCommand, SourcesCommand};
use crate::exit::{Code, not_yet};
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
        Command::Init(args) => init::run(&cli.global, &args, out),
        Command::Scan => scan::run(&cli.global, out),
        Command::Completions { shell } => {
            let mut cmd = Cli::command();
            clap_complete::generate(shell, &mut cmd, "relicstratum", &mut std::io::stdout());
            Ok(Code::Success)
        }
        Command::Schema => {
            print!("{}", rs_model::json_schema_string());
            Ok(Code::Success)
        }
        Command::Run(args) => run::run(&cli.global, &args, out).await,
        Command::Report(args) => report::run(&cli.global, &args, out),
        Command::Suggest(args) => suggest::run(&cli.global, &args, out).await,
        Command::Serve => Err(not_yet("`serve`", "M7 (scale)")),
        Command::Impact(_) => Err(not_yet("`impact`", "M8 (CI and PRs)")),
        Command::Publish(_) => Err(not_yet("`publish`", "M8 (CI and PRs)")),
        Command::Auth(
            AuthCommand::Login { .. } | AuthCommand::Status | AuthCommand::Logout { .. },
        ) => Err(not_yet("`auth`", "M6 (cloud Git)")),
        Command::Repos(ReposCommand::List { .. }) => Err(not_yet("`repos list`", "M6 (cloud Git)")),
        Command::Sources(SourcesCommand::Sync) => Err(not_yet("`sources sync`", "M6 (cloud Git)")),
        Command::Cache(CacheCommand::Clean { .. }) => {
            Err(not_yet("`cache clean`", "M6 (cloud Git)"))
        }
        Command::Doctor => Err(not_yet("`doctor`", "M9 (release)")),
    }
}
