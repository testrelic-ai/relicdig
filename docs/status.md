# Build status by milestone

The v1 build plan has ten milestones in strict order (see the build spec). This page records where the build is and how each finished milestone's acceptance checks were met.

| Milestone | State |
| --- | --- |
| M0 Workspace and licensing | Done; CI runs on GitHub (Linux, macOS, Windows) |
| M1 Config and scan | Done |
| M2 Prototype parity | Done |
| M3 Reports | Done |
| M4 Real frontends (proxy mode, source maps, CSP, HMR) | Not started |
| M5 Python and TypeScript backends | Not started (the Node bootloader for `start:` commands exists, untested) |
| M6 Cloud Git | Not started (`rd-git` holds the interface only) |
| M7 Scale (workers, Docker, fixture mode, `--repeat`) | Not started |
| M8 CI and PRs (`publish`, `impact`) | Not started |
| M9 Release (`doctor`, cargo-dist, docs) | Started: cargo-dist release pipeline and one-line installers (v0.1.0 as RelicStratum; v0.2.0 renamed RelicDig, with the `trdig` alias; v0.3.0 adds C# and .NET); `doctor`, code signing and package managers remain |

## How the acceptance checks were met

**M0.** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo deny check` pass; `relicdig about` and `--version` print the GPL notice, warranty disclaimer and source URL. Every Rust file starts with the SPDX header; `agents/` and `assets/report/` carry MIT headers and their own `LICENSE-MIT`. CI (`.github/workflows/ci.yml`, `dco.yml`) runs fmt, clippy, tests on Linux, macOS and Windows, cargo-deny, an SPDX header check and the DCO check; it has not run yet because the repository is not on GitHub.

**M1.** Config snapshot tests (three formats load to identical models; every validation error with line and fix; env expansion; TXT edge cases) and scanner snapshot tests (JS, JSX, TS, TSX, Python; stable IDs survive lines inserted above) pass. `relicdig scan` on `examples/shop-node` lists 10 frontend blocks, 19 backend blocks and 5 tests (also a CLI test).

**M2.** `relicdig run` on `examples/shop-node` reproduces the spec's per-test table exactly (see docs/decisions/0005); the receipt sent 50 ms after the response is attributed to "guest pays with card"; with `relicdig.crash.yaml` the backend dies on the first request, that test is `infra_error` with the backend's log tail and the request that killed it (status 0), the backend restarts, the next test passes, and the run exits 5. Both are automated in `crates/relicdig/tests/examples.rs` (`RELICDIG_E2E=1`) against `tests/golden/shop-node.json`.

**M3.** The HTML report opens from `file://` in headless Chromium with no console errors and no network requests, and every view, deep link and keyboard shortcut works (`tests/report/check.cjs`). `cobertura.xml` validates against the published `coverage-04.dtd` (checked with lxml). On Ubuntu, the CI `e2e` job runs `genhtml` (lcov 2.x) on `lcov.info` and `xmllint --dtdvalid` on `cobertura.xml` from a fresh run. Its first run caught a real defect that lcov 1.x never flagged: a branch whose condition line ran but whose block did not was written with a single `0` outcome, which lcov 2 rejects as inconsistent. Each branch point now has two outcomes (entered, not entered) on a counted line, and a unit test checks lcov 2's line/branch consistency rules on a real run.

**M6.** Git sources on GitHub (and Enterprise Server), GitLab (and self-managed), Bitbucket Cloud and Azure DevOps, with `auth login|status|logout`, `repos list`, `sources sync`, `cache clean`, `init --from-git` and `run --ref` ([providers](providers.md), [decision 0013](decisions/0013-cloud-git.md)).
- **Wiremock suites pass for all four providers** (`crates/rd-git/tests/providers.rs`, 33 tests): device login through `authorization_pending` and `slow_down` (GitHub, GitLab, Entra for Azure DevOps; Bitbucket has no device flow and says so), GitLab's PKCE fallback on a loopback redirect when the device endpoint is missing, refresh and a rejected refresh, `whoami`, repository lists across pages (Link headers, `X-Next-Page`, Bitbucket's `next`, Azure continuation tokens), ref resolution for a branch, a tag and a SHA, a pull request comment created and then updated in place, and HTTP 401 ("run `relicdig auth login …`") and 404 ("not found, or this credential has no access").
- **The clone cache** (`crates/rd-git/tests/cache.rs`) runs against a local upstream: a partial bare mirror, the default branch, tags, branches with slashes, short and full SHAs, worktree reuse, a sparse checkout, submodules only when asked, rebuilding after `cache clean --repos`, and a `post-checkout` hook planted in the mirror that never runs.
- **No token appears in logs, argv or `.git/config`** (`crates/relicdig/tests/git_sources.rs`). A local server plays GitHub: its API and Git smart HTTP (`git http-backend` as CGI) both refuse requests without the right `Authorization` header. `relicdig -vv --log-file … sources sync` with a fake token in `RELICDIG_GITHUB_TOKEN` succeeds; the server saw the API's `Bearer` and Git's `Basic` header; and neither the token nor its Base64 form appears in the log file (which does hold every `git` argv at debug level), stdout, stderr, the raw argv of every `git` RelicDig ran (`RELICDIG_TEST_GIT_ARGV_LOG`), or any file in the mirror and the worktree. The same tests check `scan`'s source record (provider, host, repo, ref, commit, worktree), `--with-token` login into the 0600 file, `auth status` and `logout`, a refused non-interactive `run` without `--yes`, an unknown `--ref` (exit 2) and a missing credential (exit 3, with the login command).
- **Not yet verified live.** The nightly `.github/workflows/live.yml` runs one smoke test per provider and shop-node end to end from three private repositories (GitHub, GitLab, Azure DevOps), and skips each part until its secrets and variables exist; no test accounts or repositories exist yet. TestRelic's OAuth apps are not registered, so `auth login` uses `--with-token` or `--client-id` until their client IDs are compiled in.

## Added outside the milestone plan (2026-12-13)

**Primer report redesign.** The HTML report was rebuilt from the approved mockups (GitHub Primer look, light and dark themes, the RelicDig 7.4 logo, "Built and maintained by TestRelic AI." in the footer): an Overview with run telemetry, a paginated Tests table, Test detail, a full-width Coverage view with code search (`Ctrl F`, match case, whole word, regex, lines run or missed, this file or all files), Gaps with the suggested test per gap, and Suggested tests. `results.json` gained optional run fields for it (`runner`, `frontend_mode`, `backends`, `max_settle_ms`, `telemetry`). `tests/report/check.cjs` walks every view in both themes with no console errors or network requests; the 2,000-test × 3,000-file synthetic report still opens in about 1.0 s.

**AI-suggested tests.** `relicdig suggest` and `run --suggest` ask a model chosen in the `ai` block (Ostra, Claude, OpenAI, Ollama, OpenRouter, any OpenAI-compatible router) for missing tests; see [docs/decisions/0007](decisions/0007-ai-suggested-tests.md). Verified with local mock providers in both wire formats (unit tests in `rd-suggest`, CLI tests, and the `shop_node_suggests_the_missing_tests` end-to-end run). As a one-off check, the seven suggested tests in `tests/golden/suggest-answer.json` were added to a copy of shop-node and run: frontend 10/10 and backend 19/19 blocks, matching the report's estimate. **Not yet verified against a live provider**: no provider key was available on the build machine.

**TypeScript backends.** Node backends that run TypeScript through a loader (`NODE_OPTIONS=--import tsx`) are measured on their `.ts` files through the loader's inline source maps ([decision 0008](decisions/0008-typescript-backends.md)); `backend[].ready_timeout_s` lets slow-starting servers finish their migrations. First real use: a dogfood run on the API suite of one of TestRelic's own TypeScript services (100 tests, 27 server files measured).

## C# and .NET (2026-12-14)

**.NET backends and C# tests.** `runtime: dotnet` measures a C# backend per test, and `runner: dotnet` runs C# tests with `dotnet test`, one at a time ([decision 0010](decisions/0010-csharp-dotnet.md)).
- **Scanner.** tree-sitter-c-sharp. Snapshot tests cover methods, accessors, operators, local functions, lambdas, merged `switch` labels, `#if`/`#region` lines and stable IDs, and C# test discovery is checked for NUnit, xUnit and MSTest.
- **Collector.** RelicDig builds the app from probed copies of its files through an MSBuild hook, into `.relicdig/dotnet/<backend>/`, and reads a probe compiled into the app.
  - `crates/rd-collect/tests/dotnet_build.rs` builds a real ASP.NET Core app under `TreatWarningsAsErrors`. It checks that a void lambda falls back to a statement probe, that an expression tree gets none and counts with its enclosing lambda, that a remembered step-down needs one build, and the per-request hits.
- **Example.** `examples/shop-dotnet` is the shop-node frontend and API as an ASP.NET Core minimal API, with five Playwright for .NET tests on NUnit. Its per-test results match `tests/golden/shop-dotnet.json`: the receipt sent 50 ms after the response belongs to "guest pays with card", and a crash and restart behave as for Node.
- **CI.** A new CI job runs all of these on Linux, Windows and macOS (`RELICDIG_E2E_DOTNET=1`) and checks a C# run's LCOV with `genhtml` and its Cobertura against the DTD. The HTML report of a C# run passes `tests/report/check.cjs`.

## Known limits of this build

- `publish` and `impact` report the milestone that delivers them (M8). Git sources have not run against the real providers yet (see M6 above).
- Frontend serve mode only (static files); dev servers need proxy mode (M4).
- Node and .NET backends only; one worker; spawn mode only.
- .NET backends are block-precise (a line takes the status of the block that owns it, as on the frontend); VB.NET, F# and Razor files are not measured; `dotnet test` runs in VSTest mode, not the Microsoft.Testing.Platform mode.
- The `boot.cjs` path for Node `start:` commands is written but not yet covered by an end-to-end test (M5).
- Report size budget: a synthetic 2,000-test × 3,000-file report (25 MB `data.js`) opened in 1.1 s in headless Chromium on a 32-thread desktop, with every view working; it has not been measured on a typical laptop.
- Scan budget (10,000 files, 100,000 blocks, release build, `RAYON_NUM_THREADS=4`): **warm 0.59 s** (budget 1 s, met); **cold 5.9 s** (budget 5 s, not met). On 32 threads, cold is 4.3 s. Most of the cold time is writing one cache file per source file on Windows; a single packed cache per scan is the planned fix.
- On this Windows machine the antivirus holds a freshly built, unsigned `relicdig.exe` for up to ~27 s before `main` runs (measured with `-vv` trace timestamps against the launch time). That is outside RelicDig; signed release binaries (M9) should avoid it.
