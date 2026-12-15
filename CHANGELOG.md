# Changelog

What changed in each RelicDig release. Until 1.0, a minor version can change the config file, commands or reports; this page says what to update.

## [Unreleased]

### Fixed

- Node backends started with `entry:` no longer hang when the app uses worker threads. Each worker inherited `--inspect-brk` and waited for a debugger, so its code never ran (pino transports, for one, wrote no log lines), and `process.report.getReport()`, which the Claude Agent SDK and some native-module loaders call, blocked the backend for good; every later test then failed as `infra_error` with no backend coverage. Worker threads now run; they are still not measured.
- A backend whose inspector stops answering for 60 s is restarted like a crashed one, instead of failing every later test.

## [0.3.0] - 2026-12-14

### Added

- C# and .NET backends: with `runtime: dotnet` and `entry: path/to/App.csproj`, RelicDig builds the app with a probe at the start of every method, lambda and branch and measures it per test. The build goes into `.relicdig/`; your files and your `bin/` and `obj/` stay untouched. Needs the .NET SDK 8 or later. See [decision 0010](https://github.com/testrelic-ai/relicdig/blob/main/docs/decisions/0010-csharp-dotnet.md).
- C# tests: `runner: dotnet` runs Playwright for .NET tests (NUnit, MSTest or xUnit) one at a time with `dotnet test`.
- `scan` reads C# files, `init` recognises .NET web projects and C# test projects, and `suggest` drafts C# tests when the suite is C#.
- [`examples/shop-dotnet`](https://github.com/testrelic-ai/relicdig/tree/main/examples/shop-dotnet): the shop example with an ASP.NET Core backend and C# tests.
- [SECURITY.md](https://github.com/testrelic-ai/relicdig/blob/main/SECURITY.md): how to report a vulnerability.

### Changed

- The scan skips `bin/`, `obj/` and generated C# files (`*.g.cs`, `*.g.i.cs`, `*.Designer.cs`) by default.
- The report header shows only the logo.

### Fixed

- The report's "run this test alone" command now escapes `\`, `$` and backticks as well as `"`, so a test title containing them pastes as a working command.

## [0.2.0] - 2026-12-14

### Changed

- RelicStratum is now RelicDig: the command is `relicdig`, and the installers also add the short alias `trdig`. The config file is `relicdig.yaml`, the run folder `.relicdig/` and the environment variables `RELICDIG_*`. The old names are not read, so rename them in existing setups. See [decision 0009](https://github.com/testrelic-ai/relicdig/blob/main/docs/decisions/0009-rename-to-relicdig.md).
- The install links are https://is.gd/relicdig (macOS and Linux) and https://is.gd/relicdig_ps (Windows).

## [0.1.0] - 2026-12-14

First release, as RelicStratum: per-test coverage for Playwright tests in JavaScript or TypeScript over Node.js backends and the frontend, an HTML report, LCOV and Cobertura output, AI-suggested tests for the code no test reached, and one-line installers for macOS, Linux and Windows.

[0.3.0]: https://github.com/testrelic-ai/relicdig/releases/tag/v0.3.0
[0.2.0]: https://github.com/testrelic-ai/relicdig/releases/tag/v0.2.0
[0.1.0]: https://github.com/testrelic-ai/relicdig/releases/tag/v0.1.0
