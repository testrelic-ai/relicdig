// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! `relicdig`: per-test frontend and backend coverage for end-to-end suites.

mod approve;
mod changes;
mod cli;
mod commands;
mod docker;
mod embedded;
mod exit;
mod gitsrc;
mod logging;
mod nextjs;
mod output;
mod project;
mod stack;
mod store;

use std::process::ExitCode;

use clap::Parser;

use crate::cli::Cli;
use crate::exit::{Code, code_of};
use crate::output::Out;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let out = Out::new(&cli.global);
    // reqwest is built without a default crypto provider. ring builds on every
    // release target with only a C compiler (aws-lc-rs needs CMake/NASM on
    // Windows); see docs/decisions/0002-tls-crypto-provider.md.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    if let Err(e) = logging::init(cli.global.verbose, cli.global.log_file.as_deref()) {
        out.error(
            &format!("cannot set up logging: {e:#}"),
            Code::Environment.as_i32(),
        );
        return ExitCode::from(Code::Environment.as_i32() as u8);
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(8 << 20)
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            out.error(
                &format!("cannot start the async runtime: {e}"),
                Code::Environment.as_i32(),
            );
            return ExitCode::from(Code::Environment.as_i32() as u8);
        }
    };
    tracing::debug!(command = ?std::env::args().nth(1), "relicdig started");
    let result = runtime.block_on(commands::dispatch(cli, &out));
    tracing::debug!("command finished");
    // Child processes are torn down by their owners; don't wait on stray tasks.
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    match result {
        Ok(code) => ExitCode::from(code.as_i32() as u8),
        Err(e) => {
            let code = code_of(&e);
            out.error(&logging::redact(&format!("{e:#}")), code.as_i32());
            ExitCode::from(code.as_i32() as u8)
        }
    }
}
