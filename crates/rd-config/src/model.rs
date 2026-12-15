// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

//! The config file as written. [`crate::Config`] is the validated, resolved form.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::de;

#[derive(Deserialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct RawConfig {
    #[serde(default, deserialize_with = "de::opt_num")]
    pub version: Option<u32>,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub project: Option<String>,
    #[serde(default)]
    pub sources: BTreeMap<String, RawSource>,
    #[serde(default)]
    pub frontend: Option<RawFrontend>,
    /// Normalised to a list by the loader (a single object becomes `[object]`).
    #[serde(default)]
    pub backend: Vec<RawBackend>,
    #[serde(default)]
    pub e2e: Option<RawE2e>,
    #[serde(default)]
    pub run: RawRun,
    #[serde(default)]
    pub report: RawReport,
    #[serde(default)]
    pub thresholds: RawThresholds,
    #[serde(default, deserialize_with = "de::string_list")]
    pub include: Vec<String>,
    #[serde(default, deserialize_with = "de::string_list")]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub docker: Option<RawDocker>,
    #[serde(default)]
    pub ai: Option<RawAi>,
}

/// Which model service `relicdig suggest` talks to.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum AiProvider {
    /// TestRelic AI (the Ostra models). `ostra`, its earlier name, is still accepted.
    #[serde(alias = "ostra")]
    Testrelic,
    Anthropic,
    Openai,
    Ollama,
    Openrouter,
    OpenaiCompatible,
}

impl AiProvider {
    pub const ALL: [AiProvider; 6] = [
        AiProvider::Testrelic,
        AiProvider::Anthropic,
        AiProvider::Openai,
        AiProvider::Ollama,
        AiProvider::Openrouter,
        AiProvider::OpenaiCompatible,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AiProvider::Testrelic => "testrelic",
            AiProvider::Anthropic => "anthropic",
            AiProvider::Openai => "openai",
            AiProvider::Ollama => "ollama",
            AiProvider::Openrouter => "openrouter",
            AiProvider::OpenaiCompatible => "openai-compatible",
        }
    }

    pub fn parse(s: &str) -> Option<AiProvider> {
        if s == "ostra" {
            return Some(AiProvider::Testrelic);
        }
        AiProvider::ALL.into_iter().find(|p| p.as_str() == s)
    }

    /// Base URL used when the config names none.
    pub fn default_base_url(self) -> Option<&'static str> {
        match self {
            AiProvider::Testrelic => Some("https://ostra.testrelic.ai/api/v1"),
            AiProvider::Anthropic => Some("https://api.anthropic.com"),
            AiProvider::Openai => Some("https://api.openai.com/v1"),
            AiProvider::Ollama => Some("http://localhost:11434/v1"),
            AiProvider::Openrouter => Some("https://openrouter.ai/api/v1"),
            AiProvider::OpenaiCompatible => None,
        }
    }

    /// Model used when the config names none.
    pub fn default_model(self) -> Option<&'static str> {
        match self {
            AiProvider::Testrelic => Some("ostra-pro"),
            AiProvider::Anthropic => Some("claude-opus-5-5"),
            _ => None,
        }
    }

    /// Environment variable the key is read from when the config names none.
    pub fn default_key_env(self) -> Option<&'static str> {
        match self {
            AiProvider::Testrelic => Some("OSTRA_API_KEY"),
            AiProvider::Anthropic => Some("ANTHROPIC_API_KEY"),
            AiProvider::Openai => Some("OPENAI_API_KEY"),
            AiProvider::Openrouter => Some("OPENROUTER_API_KEY"),
            AiProvider::Ollama | AiProvider::OpenaiCompatible => None,
        }
    }

    /// Human name for messages and the report.
    pub fn display_name(self) -> &'static str {
        match self {
            AiProvider::Testrelic => "Ostra",
            AiProvider::Anthropic => "Claude",
            AiProvider::Openai => "OpenAI",
            AiProvider::Ollama => "Ollama",
            AiProvider::Openrouter => "OpenRouter",
            AiProvider::OpenaiCompatible => "OpenAI-compatible endpoint",
        }
    }
}

/// How much of the code goes to the model.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum AiSend {
    /// Each gap's code with a few lines of context, plus the test files.
    #[default]
    Snippets,
    /// Block names and line ranges, and test titles only: no source code.
    Outline,
}

impl AiSend {
    pub fn as_str(self) -> &'static str {
        match self {
            AiSend::Snippets => "snippets",
            AiSend::Outline => "outline",
        }
    }
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct RawAi {
    pub provider: AiProvider,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub model: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub api_key_env: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub base_url: Option<String>,
    #[serde(default)]
    pub send: AiSend,
    #[serde(default = "max_suggestions", deserialize_with = "de::num")]
    pub max_suggestions: u32,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub timeout: Option<String>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct RawSource {
    #[serde(default, deserialize_with = "de::opt_string")]
    pub path: Option<String>,
    #[serde(default)]
    pub git: Option<RawGit>,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    Github,
    Gitlab,
    Bitbucket,
    Azure,
}

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::Github => "github",
            ProviderKind::Gitlab => "gitlab",
            ProviderKind::Bitbucket => "bitbucket",
            ProviderKind::Azure => "azure",
        }
    }
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct RawGit {
    pub provider: ProviderKind,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub host: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub repo: String,
    #[serde(rename = "ref", default, deserialize_with = "de::opt_string")]
    pub git_ref: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub path: Option<String>,
    #[serde(default, deserialize_with = "de::boolean")]
    pub submodules: bool,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum FrontendMode {
    #[default]
    Serve,
    Proxy,
}

impl FrontendMode {
    pub fn as_str(self) -> &'static str {
        match self {
            FrontendMode::Serve => "serve",
            FrontendMode::Proxy => "proxy",
        }
    }
}

/// The frontend's framework, for the rules that put files in tiers.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Framework {
    /// `next` when a `next.config.*` file is in the frontend root or a folder
    /// above it, up to the frontend's own package (the nearest folder with a
    /// `package.json`) and never above the source folder; else `none`.
    #[default]
    Auto,
    Next,
    None,
}

impl Framework {
    pub fn as_str(self) -> &'static str {
        match self {
            Framework::Auto => "auto",
            Framework::Next => "next",
            Framework::None => "none",
        }
    }
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct RawFrontend {
    #[serde(default, deserialize_with = "de::opt_string")]
    pub source: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub root: String,
    #[serde(default)]
    pub mode: FrontendMode,
    #[serde(default)]
    pub serve: Option<RawServe>,
    #[serde(default)]
    pub proxy: Option<RawProxy>,
    #[serde(default = "yes", deserialize_with = "de::boolean")]
    pub sourcemaps: bool,
    #[serde(default, deserialize_with = "de::boolean")]
    pub keep_devtools_maps: bool,
    #[serde(default)]
    pub framework: Framework,
    #[serde(default)]
    pub docker: Option<RawRoleDocker>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct RawServe {
    #[serde(default, deserialize_with = "de::opt_string")]
    pub dir: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub index: Option<String>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct RawProxy {
    #[serde(default, deserialize_with = "de::opt_string")]
    pub start: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub upstream: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub ready: Option<String>,
    /// A backend that is the dev server (Next.js: one server for pages and
    /// server code). Replaces `start` and `upstream`.
    #[serde(default, deserialize_with = "de::opt_string")]
    pub backend: Option<String>,
    /// Longest wait for the dev server to answer `ready` with a 2xx.
    #[serde(default = "dev_ready_timeout", deserialize_with = "de::num")]
    pub ready_timeout_s: u64,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Node,
    Python,
    // Accepted by the parser so validation can say they are not in v1.
    Go,
    Jvm,
    Dotnet,
    Rust,
}

impl Runtime {
    pub fn as_str(self) -> &'static str {
        match self {
            Runtime::Node => "node",
            Runtime::Python => "python",
            Runtime::Go => "go",
            Runtime::Jvm => "jvm",
            Runtime::Dotnet => "dotnet",
            Runtime::Rust => "rust",
        }
    }
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct RawBackend {
    #[serde(default, deserialize_with = "de::opt_string")]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub source: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub root: String,
    pub runtime: Runtime,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub entry: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub start: Option<String>,
    /// Node: a glob on the real path of the main script of the process to
    /// measure, for launchers that fork (replaces the built-in rules).
    #[serde(default, deserialize_with = "de::opt_string")]
    pub process: Option<String>,
    #[serde(default, deserialize_with = "de::opt_num")]
    pub port: Option<u16>,
    #[serde(default, deserialize_with = "de::opt_string_list")]
    pub routes: Option<Vec<String>>,
    #[serde(default, deserialize_with = "de::string_map")]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub docker: Option<RawBackendDocker>,
    /// Longest wait for the backend to start listening, in seconds.
    #[serde(default = "ready_timeout", deserialize_with = "de::num")]
    pub ready_timeout_s: u64,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RunnerKind {
    #[default]
    Playwright,
    /// `dotnet test`: C# tests (Playwright for .NET with NUnit, MSTest or xUnit).
    Dotnet,
    // Accepted by the parser so validation can say they are not in v1.
    Cypress,
    Webdriverio,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct RawE2e {
    #[serde(default, deserialize_with = "de::opt_string")]
    pub source: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub root: String,
    #[serde(default)]
    pub runner: RunnerKind,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub command: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub install: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub project: Option<String>,
    #[serde(default, deserialize_with = "de::opt_string")]
    pub base_url_env: Option<String>,
    #[serde(default)]
    pub docker: Option<RawE2eDocker>,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RunMode {
    #[default]
    Spawn,
    Fixture,
}

impl RunMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RunMode::Spawn => "spawn",
            RunMode::Fixture => "fixture",
        }
    }
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct RawRun {
    #[serde(default = "one", deserialize_with = "de::num")]
    pub workers: u32,
    #[serde(default)]
    pub mode: RunMode,
    #[serde(default = "settle", deserialize_with = "de::num")]
    pub settle_ms: u64,
    #[serde(default = "max_settle", deserialize_with = "de::num")]
    pub max_settle_ms: u64,
    #[serde(default = "test_timeout", deserialize_with = "de::num")]
    pub test_timeout_s: u64,
}

impl Default for RawRun {
    fn default() -> Self {
        RawRun {
            workers: one(),
            mode: RunMode::Spawn,
            settle_ms: settle(),
            max_settle_ms: max_settle(),
            test_timeout_s: test_timeout(),
        }
    }
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum ReportFormat {
    Html,
    Json,
    Lcov,
    Cobertura,
    Markdown,
}

impl ReportFormat {
    pub const ALL: [ReportFormat; 5] = [
        ReportFormat::Html,
        ReportFormat::Json,
        ReportFormat::Lcov,
        ReportFormat::Cobertura,
        ReportFormat::Markdown,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ReportFormat::Html => "html",
            ReportFormat::Json => "json",
            ReportFormat::Lcov => "lcov",
            ReportFormat::Cobertura => "cobertura",
            ReportFormat::Markdown => "markdown",
        }
    }
}

#[derive(Deserialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct RawReport {
    #[serde(default, deserialize_with = "de::opt_string")]
    pub out: Option<String>,
    #[serde(default, deserialize_with = "de::opt_enum_list")]
    pub formats: Option<Vec<ReportFormat>>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct RawThresholds {
    #[serde(default, deserialize_with = "de::opt_num")]
    pub frontend_blocks: Option<f64>,
    #[serde(default, deserialize_with = "de::opt_num")]
    pub backend_blocks: Option<f64>,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum DockerCli {
    #[default]
    Docker,
    Podman,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct RawDocker {
    #[serde(default, deserialize_with = "de::string_list")]
    pub compose: Vec<String>,
    #[serde(default)]
    pub cli: DockerCli,
    #[serde(default, deserialize_with = "de::boolean")]
    pub keep: bool,
    #[serde(default = "yes", deserialize_with = "de::boolean")]
    pub build: bool,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RawRoleDocker {
    #[serde(deserialize_with = "de::string")]
    pub service: String,
    #[serde(deserialize_with = "de::num")]
    pub port: u16,
    /// Container folder to repo folder, for the source paths a dev server in
    /// the container writes into its maps (frontend only).
    #[serde(default, deserialize_with = "de::string_map")]
    pub path_map: BTreeMap<String, String>,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RawBackendDocker {
    #[serde(deserialize_with = "de::string")]
    pub service: String,
    #[serde(deserialize_with = "de::num")]
    pub port: u16,
    #[serde(default, deserialize_with = "de::string_map")]
    pub path_map: BTreeMap<String, String>,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RawE2eDocker {
    #[serde(deserialize_with = "de::string")]
    pub service: String,
}

fn yes() -> bool {
    true
}
fn one() -> u32 {
    1
}
fn settle() -> u64 {
    300
}
fn max_settle() -> u64 {
    5000
}
fn test_timeout() -> u64 {
    120
}
fn ready_timeout() -> u64 {
    30
}
fn dev_ready_timeout() -> u64 {
    120
}
fn max_suggestions() -> u32 {
    10
}
