// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! Command-line interface. Every flag can also be set with an env var:
//! `RELICSTRATUM_` plus the flag name in upper case.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

pub const LONG_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    "\nCopyright (C) 2026 TestRelic AI and RelicStratum contributors",
    "\nLicense GPL-3.0-or-later: GNU GPL version 3 or later <https://www.gnu.org/licenses/gpl-3.0.html>",
    "\nThis program comes with ABSOLUTELY NO WARRANTY. This is free software, and you are",
    "\nwelcome to redistribute it under certain conditions; run `relicstratum about` for details.",
    "\nSource code: https://github.com/testrelic-ai/relicstratum"
);

#[derive(Parser, Debug)]
#[command(
    name = "relicstratum",
    version,
    long_version = LONG_VERSION,
    about = "Per-test frontend and backend coverage for end-to-end suites",
    long_about = "RelicStratum runs a web app's end-to-end suite and reports, for each test, exactly which frontend and backend code that test executed.",
    propagate_version = true,
    max_term_width = 100
)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Args, Debug, Clone)]
pub struct Global {
    /// Config file (default: relicstratum.yaml, .yml, .json or .txt in the current folder)
    #[arg(
        short = 'c',
        long,
        global = true,
        env = "RELICSTRATUM_CONFIG",
        value_name = "PATH"
    )]
    pub config: Option<PathBuf>,
    /// More output (-v), debug logs (-vv), trace logs (-vvv)
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,
    /// Only print errors and the final result
    #[arg(short, long, global = true, env = "RELICSTRATUM_QUIET")]
    pub quiet: bool,
    /// When to use colour
    #[arg(long, value_enum, default_value_t = ColorChoice::Auto, global = true, env = "RELICSTRATUM_COLOR")]
    pub color: ColorChoice,
    /// Emit an NDJSON event stream instead of human output
    #[arg(long, global = true, env = "RELICSTRATUM_JSON")]
    pub json: bool,
    /// Output folder for runs (default: report.out from the config, `.relicstratum`)
    #[arg(long, global = true, env = "RELICSTRATUM_RUN_DIR", value_name = "PATH")]
    pub run_dir: Option<PathBuf>,
    /// Also write logs to this file
    #[arg(
        long,
        global = true,
        env = "RELICSTRATUM_LOG_FILE",
        value_name = "PATH"
    )]
    pub log_file: Option<PathBuf>,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorChoice {
    Auto,
    Always,
    Never,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFormat {
    Yaml,
    Json,
    Txt,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunModeArg {
    Spawn,
    Fixture,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailOn {
    Tests,
    Threshold,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReportFormatArg {
    Html,
    Json,
    Lcov,
    Cobertura,
    Markdown,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImpactPrint {
    Grep,
    Files,
    Json,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderArg {
    Github,
    Gitlab,
    Bitbucket,
    Azure,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Write a starter config
    Init(InitArgs),
    /// Validate the config, resolve sources and list files, blocks and tests (runs nothing)
    Scan,
    /// Run the suite with coverage and write all reports
    Run(RunArgs),
    /// Start one stack with no runner and record everything done in the browser until Ctrl+C
    Serve,
    /// Rebuild outputs from a stored run
    Report(ReportArgs),
    /// Ask a model you choose for the tests a run is missing (see `ai` in the config)
    Suggest(SuggestArgs),
    /// List the tests whose recorded coverage touches the blocks changed between two refs
    Impact(ImpactArgs),
    /// Post or update the summary comment on a pull or merge request
    Publish(PublishArgs),
    /// Log in to a Git provider, or show and remove stored credentials
    #[command(subcommand)]
    Auth(AuthCommand),
    /// List repositories the stored credential can read
    #[command(subcommand)]
    Repos(ReposCommand),
    /// Fetch every Git source at its configured ref and print the resolved commits
    #[command(subcommand)]
    Sources(SourcesCommand),
    /// Remove cached clones and old runs
    #[command(subcommand)]
    Cache(CacheCommand),
    /// Check git, node, python, browsers, ports, credentials and config, and print fixes
    Doctor,
    /// License, warranty notice, source URL and third-party notices
    About,
    /// Print shell completions
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Print the JSON Schema of results.json
    #[command(hide = true)]
    Schema,
}

#[derive(Args, Debug)]
pub struct InitArgs {
    /// Config format to write
    #[arg(long, value_enum, default_value_t = ConfigFormat::Yaml, env = "RELICSTRATUM_FORMAT")]
    pub format: ConfigFormat,
    /// Frontend source folder
    #[arg(long, value_name = "PATH", env = "RELICSTRATUM_FE")]
    pub fe: Option<PathBuf>,
    /// Backend source folder
    #[arg(long, value_name = "PATH", env = "RELICSTRATUM_BE")]
    pub be: Option<PathBuf>,
    /// E2E tests folder
    #[arg(long, value_name = "PATH", env = "RELICSTRATUM_TESTS")]
    pub tests: Option<PathBuf>,
    /// Pick repositories from a logged-in Git provider
    #[arg(long, env = "RELICSTRATUM_FROM_GIT")]
    pub from_git: bool,
    /// Overwrite an existing config
    #[arg(long, env = "RELICSTRATUM_FORCE")]
    pub force: bool,
}

#[derive(Args, Debug, Clone)]
pub struct RunArgs {
    /// Only run tests whose full title contains this text
    #[arg(long, value_name = "TEXT", env = "RELICSTRATUM_FILTER")]
    pub filter: Option<String>,
    /// Independent stacks to run side by side
    #[arg(long, value_name = "N", env = "RELICSTRATUM_WORKERS")]
    pub workers: Option<u32>,
    /// spawn (zero changes) or fixture (needs @relicstratum/playwright)
    #[arg(long, value_enum, env = "RELICSTRATUM_MODE")]
    pub mode: Option<RunModeArg>,
    /// Override a Git source's ref, e.g. --ref web=feature/x
    #[arg(long = "ref", value_name = "SOURCE=REF")]
    pub refs: Vec<String>,
    /// Open the HTML report when done
    #[arg(long, env = "RELICSTRATUM_OPEN")]
    pub open: bool,
    /// What makes the run fail
    #[arg(
        long,
        value_enum,
        value_delimiter = ',',
        default_value = "tests",
        env = "RELICSTRATUM_FAIL_ON"
    )]
    pub fail_on: Vec<FailOn>,
    /// Minimum frontend blocks reached, in percent
    #[arg(long, value_name = "PCT", env = "RELICSTRATUM_MIN_FRONTEND_BLOCKS")]
    pub min_frontend_blocks: Option<f64>,
    /// Minimum backend blocks reached, in percent
    #[arg(long, value_name = "PCT", env = "RELICSTRATUM_MIN_BACKEND_BLOCKS")]
    pub min_backend_blocks: Option<f64>,
    /// Quiet time to wait after each test before reading coverage
    #[arg(long, value_name = "N", env = "RELICSTRATUM_SETTLE_MS")]
    pub settle_ms: Option<u64>,
    /// Keep raw V8 dumps, agent snapshots and hit logs
    #[arg(long, env = "RELICSTRATUM_KEEP_RAW")]
    pub keep_raw: bool,
    /// Skip writing reports (results.json is always written)
    #[arg(long, env = "RELICSTRATUM_NO_REPORT")]
    pub no_report: bool,
    /// Leave source code out of the HTML report
    #[arg(long, env = "RELICSTRATUM_REDACT_SOURCE")]
    pub redact_source: bool,
    /// Run each test N times and flag coverage that differs between runs
    #[arg(long, value_name = "N", env = "RELICSTRATUM_REPEAT")]
    pub repeat: Option<u32>,
    /// Don't ask before running commands from remote sources (for CI)
    #[arg(long, short = 'y', env = "RELICSTRATUM_YES")]
    pub yes: bool,
    /// After the run, ask the model in the config's `ai` block for the tests that are missing
    #[arg(long, env = "RELICSTRATUM_SUGGEST")]
    pub suggest: bool,
}

#[derive(Args, Debug)]
pub struct ReportArgs {
    /// Run ID, or `latest`
    #[arg(long, default_value = "latest", env = "RELICSTRATUM_RUN")]
    pub run: String,
    /// Formats to build (default: the config's report.formats)
    #[arg(
        long,
        value_enum,
        value_delimiter = ',',
        env = "RELICSTRATUM_REPORT_FORMAT"
    )]
    pub format: Vec<ReportFormatArg>,
    /// Leave source code out of the HTML report
    #[arg(long, env = "RELICSTRATUM_REDACT_SOURCE")]
    pub redact_source: bool,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiProviderArg {
    #[value(alias = "ostra")]
    Testrelic,
    Anthropic,
    Openai,
    Ollama,
    Openrouter,
    OpenaiCompatible,
}

impl AiProviderArg {
    pub fn to_config(self) -> rs_config::AiProvider {
        use rs_config::AiProvider as P;
        match self {
            AiProviderArg::Testrelic => P::Testrelic,
            AiProviderArg::Anthropic => P::Anthropic,
            AiProviderArg::Openai => P::Openai,
            AiProviderArg::Ollama => P::Ollama,
            AiProviderArg::Openrouter => P::Openrouter,
            AiProviderArg::OpenaiCompatible => P::OpenaiCompatible,
        }
    }
}

#[derive(Args, Debug)]
pub struct SuggestArgs {
    /// Run ID, or `latest`
    #[arg(long, default_value = "latest", env = "RELICSTRATUM_RUN")]
    pub run: String,
    /// Build and save the prompt, but send nothing
    #[arg(long, env = "RELICSTRATUM_DRY_RUN")]
    pub dry_run: bool,
    /// Provider for this call, overriding the config
    #[arg(long, value_enum, value_name = "P", env = "RELICSTRATUM_AI_PROVIDER")]
    pub provider: Option<AiProviderArg>,
    /// Model for this call, overriding the config
    #[arg(long, value_name = "M", env = "RELICSTRATUM_AI_MODEL")]
    pub model: Option<String>,
    /// API root for this call, overriding the config
    #[arg(long, value_name = "URL", env = "RELICSTRATUM_AI_BASE_URL")]
    pub base_url: Option<String>,
    /// Open the HTML report when done
    #[arg(long, env = "RELICSTRATUM_OPEN")]
    pub open: bool,
    /// Leave source code out of the rebuilt HTML report
    #[arg(long, env = "RELICSTRATUM_REDACT_SOURCE")]
    pub redact_source: bool,
}

#[derive(Args, Debug)]
pub struct ImpactArgs {
    #[arg(long, value_name = "REF")]
    pub base: String,
    #[arg(long, value_name = "REF")]
    pub head: Option<String>,
    #[arg(long, value_name = "ID")]
    pub run: Option<String>,
    #[arg(long, value_enum, default_value_t = ImpactPrint::Grep)]
    pub print: ImpactPrint,
}

#[derive(Args, Debug)]
pub struct PublishArgs {
    #[arg(long, value_name = "N")]
    pub pr: Option<u64>,
    #[arg(long, value_name = "ID")]
    pub run: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum AuthCommand {
    /// Interactive login (device flow, or reads a token from stdin)
    Login {
        #[arg(value_enum)]
        provider: ProviderArg,
        #[arg(long, value_name = "H")]
        host: Option<String>,
        #[arg(long)]
        with_token: bool,
        #[arg(long, value_name = "ID")]
        client_id: Option<String>,
        /// Store credentials in a 0600 file when there is no OS keychain
        #[arg(long)]
        insecure_storage: bool,
    },
    /// Show stored credentials (never prints a token)
    Status,
    /// Remove stored credentials
    Logout {
        #[arg(value_enum)]
        provider: ProviderArg,
        #[arg(long, value_name = "H")]
        host: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ReposCommand {
    /// List repositories the stored credential can read
    List {
        #[arg(value_enum)]
        provider: ProviderArg,
        #[arg(long, value_name = "O")]
        org: Option<String>,
        #[arg(long, value_name = "H")]
        host: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum SourcesCommand {
    /// Fetch every Git source at its configured ref
    Sync,
}

#[derive(Subcommand, Debug)]
pub enum CacheCommand {
    /// Remove cached clones and/or old runs
    Clean {
        #[arg(long)]
        repos: bool,
        #[arg(long)]
        runs: bool,
        /// With --runs: how many recent runs to keep
        #[arg(long, value_name = "N", default_value_t = 5)]
        keep: usize,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
