<div align="center">

<a href="https://github.com/testrelic-ai/relicdig">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/relicdig-mark-dark.svg">
    <img src="docs/assets/relicdig-mark.svg" alt="RelicDig logo" width="60" height="92">
  </picture>
</a>

# RelicDig

**Per-test end-to-end coverage: the frontend and backend code each E2E test ran.**

RelicDig is an open-source command-line tool, one self-contained Rust executable, that runs your Playwright end-to-end suite (JavaScript, TypeScript or C#) and records, **for every single test**, which browser code and which server code that test executed, for Node.js, Python and .NET backends. The frontend can be static files or a dev server such as Vite, webpack or Next.js (whose server code is measured too), and the code can come from local folders or from GitHub, GitLab, Bitbucket or Azure DevOps. It needs no changes to your app or your tests.

[![CI](https://github.com/testrelic-ai/relicdig/actions/workflows/ci.yml/badge.svg)](https://github.com/testrelic-ai/relicdig/actions/workflows/ci.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)
[![Written in Rust](https://img.shields.io/badge/written_in-Rust-dea584)](Cargo.toml)
[![Developed by TestRelic AI](https://img.shields.io/badge/developed_by-TestRelic_AI-005D20)](https://testrelic.ai)

**[Website](https://testrelic-ai.github.io/relicdig/)** · **[Live demo report](https://testrelic-ai.github.io/relicdig/demo/report/)** · [The report](#the-report) · [Quick start](#quick-start) · [AI-suggested tests](#ai-suggested-tests) · [CI and pull requests](#ci-and-pull-requests) · [Architecture](#architecture) · [What works today](#what-works-today) · [FAQ](#faq) · [Docs](docs/)

</div>

## What RelicDig answers

| Question | How RelicDig answers it |
| --- | --- |
| **What did this test touch?** | Every frontend and backend block (function, method, callback, branch) and every line the test executed, per test. |
| **What does no E2E test reach?** | Blocks that no test ran, across both tiers, largest first: the Gaps view. |
| **Where did this failing test go wrong?** | Frontend or backend, from the code each tier ran and the responses the backend gave ("points to frontend · backend answered 402"). |
| **Which tests should run for this change?** | `relicdig impact` maps the changed lines to blocks and prints a Playwright `--grep` pattern for the tests whose recorded coverage includes them; a change it cannot map selects every test and says why. `relicdig publish` puts the answer in one pull request comment. |
| **Which tests are missing?** | Optionally, a model you choose (Ostra, Claude, OpenAI, Ollama, OpenRouter or any OpenAI-compatible router) drafts the missing tests for the gaps, and RelicDig checks every draft against the run. |

The only contract with your suite is that it reads its base URL from an environment variable (`E2E_BASE_URL` by default).

## The report

Every run writes an offline HTML report, in GitHub's Primer style, with light and dark themes. It opens from `file://`, makes no network requests and needs no server.

The screenshots below are of [`examples/shop-node`](examples/shop-node) in this repository: a small Node checkout app with five Playwright tests, one of which fails on purpose. The suggested tests came from Ostra Pro.

**Overview:** the run at a glance. It shows where the failing test points, the run telemetry (wall time, pass rate, frontend and backend blocks reached, backend requests), time per test, signals about the run's health, coverage by file and the largest gaps.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/overview-dark.png">
  <img src="docs/images/overview.png" alt="RelicDig report overview: 1 of 5 tests failed, the failure points to the frontend, run telemetry with 16.5 s wall time, 80% pass rate, 90% of frontend blocks and 57.9% of backend blocks reached, time per test and run signals">
</picture>

<table>
  <tr>
    <td width="50%" valign="top">
      <b>Suggested tests:</b> missing E2E tests drafted by the model you choose for this run's gaps. Each draft lists the gaps it would reach and its gain, which RelicDig works out itself.<br><br>
      <img src="docs/images/suggested-tests.png" alt="Suggested tests view: 8 AI-drafted Playwright tests from Ostra Pro that together would reach all 9 gaps, backend coverage 57.9% to 100%, with the first draft expanded">
    </td>
    <td width="50%" valign="top">
      <b>Coverage and code search:</b> the union over all tests with a file tree and per-line test counts. Select a line to see which tests ran it. Search with <kbd>Ctrl</kbd>+<kbd>F</kbd>: match case, whole word, regex, run or missed lines only, this file or all files.<br><br>
      <img src="docs/images/coverage-search.png" alt="Coverage view of backend/src/server.js: lines run by 4 tests in blue, missed lines in orange, a search for writeHead with 3 of 5 matches, and the list of tests that ran line 20">
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <b>Test detail:</b> the error, the backend requests the test made (with their <code>traceparent</code>), and the code this one test ran in each tier.<br><br>
      <img src="docs/images/test-detail.png" alt="Test detail for the failing test 'declined card shows error': the assertion error, the backend request that answered 402, and the code this test ran">
    </td>
    <td width="50%" valign="top">
      <b>Gaps:</b> blocks no test reached, grouped by file and sorted by size, with the suggested test that would reach each one.<br><br>
      <img src="docs/images/gaps.png" alt="Gaps view: 9 blocks no test reached, including refund() in backend/src/checkout.js and the /api/refunds route in server.js">
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <b>Tests:</b> every test with its status, duration, the frontend and backend blocks it reached and its backend requests. Filter, sort, page through thousands of tests, and navigate with <kbd>j</kbd> / <kbd>k</kbd> / <kbd>Enter</kbd>.<br><br>
      <img src="docs/images/tests.png" alt="Tests view: five Playwright tests with status, duration, frontend and backend blocks reached and backend requests per test">
    </td>
  </tr>
</table>

## Quick start

```sh
curl -fsSL https://is.gd/relicdig | sh     # Linux and macOS
irm https://is.gd/relicdig_ps | iex        # Windows (PowerShell)

cd your-project
relicdig init          # writes relicdig.yaml (or --format json|txt)
relicdig doctor        # checks git, node, browsers, ports and credentials, and prints fixes
relicdig scan          # checks the config, lists blocks and tests; runs nothing
relicdig run --open    # runs the suite with coverage and opens the HTML report
```

This is `relicdig run` on `examples/shop-node`:

```text
$ relicdig run
[1/5] Loading config
      relicdig.yaml (yaml), project shop-node
[2/5] Scanning code
      1 frontend file (10 blocks), 3 backend files (19 blocks)
[3/5] Starting stack
      backend api (node) on 127.0.0.1:55231
      gateway http://127.0.0.1:55236
[4/5] Running tests
  ✓ passed  checkout › guest pays with card          311 ms  fe  3/10  be  7/19  1 req
  ✗ failed  checkout › declined card shows error    2224 ms  fe  3/10  be  6/19  1 req
      Error: expect(locator).toHaveText(expected) failed
      Locator:  locator('#message')
      Expected: "Payment failed: Card declined"
  ✓ passed  checkout › empty card number blocked     211 ms  fe  3/10  be  0/19  0 req
  ✓ passed  coupon › apply valid coupon              242 ms  fe  4/10  be  4/19  1 req
  ✓ passed  coupon › reject expired coupon           274 ms  fe  4/10  be  5/19  1 req
[5/5] Writing results
5 tests · 4 passed · 1 failed · frontend 9/10 blocks · backend 11/19 blocks · 16.5 s
      results: .relicdig/runs/20261213T220007Z-48a19d/results.json
      report:  .relicdig/runs/20261213T220007Z-48a19d/report/index.html
```

For larger suites, `relicdig run --workers 4` starts four independent stacks and deals the tests across them; each stack still runs one test at a time, so every test's coverage is only the code it caused. Fixture mode (`--mode fixture`) saves Playwright's start-up on every test with one changed import ([`@relicdig/playwright`](agents/playwright), not on npm yet). `--repeat 3` runs every test three times and flags the blocks only some runs reached. Node and Python backends, and the frontend, can also run in your own Docker Compose services. Details: [parallel stacks](docs/configuration.md#parallel-stacks-fixture-mode-and-repeats) and [Docker](docs/configuration.md#docker).

### Dev servers (Vite, webpack, Next.js)

With `mode: proxy` RelicDig starts your dev server and sits in front of it. It maps the bundler's output back to your `.tsx`, `.ts` and `.jsx` files through the source maps the dev server already serves, Turbopack's index maps and webpack's `eval` modules included, and HMR keeps working through it. [`examples/shop-vite`](examples/shop-vite) is the shop as a Vite + React + TypeScript app, with a TypeScript backend started by `tsx`:

```yaml
frontend:
  root: frontend/src
  mode: proxy
  proxy:
    start: npx vite frontend --port ${PORT} --strictPort --bypass-lock
    upstream: http://127.0.0.1:${PORT}
backend: { name: api, root: backend/src, runtime: node, start: npx tsx backend/src/server.ts, routes: [/api] }
```

`--bypass-lock` lets Vite 8 start one dev server per worker. The same frontend also runs under webpack-dev-server with webpack's default `eval` devtool (`relicdig.webpack.yaml`): that devtool writes no source maps, so each module is matched to its file by block names, with a `no_sourcemap` warning per file. When a run puts counters in no script, or no test hits a frontend block, it prints a warning that names the likely cause (also kept in `results.json` and `summary.md`). `relicdig serve` starts the same stack with no tests: use the app in your browser through the gateway, then press Enter to write a report of everything you did. Details: [proxy mode](docs/configuration.md#proxy-mode-dev-servers).

### Next.js

[`examples/shop-next`](examples/shop-next) is the same shop as a Next.js 16 App Router app. Its dev server is also a backend, so RelicDig measures the code Next.js runs on the server (Server Components, route handlers and server actions) per test, next to the browser code:

```yaml
frontend:
  root: app
  mode: proxy
  proxy: { backend: next }       # the backend `next` is the dev server
backend:
  name: next
  root: app
  runtime: node
  start: npx next dev --port ${PORT}
  routes: [/api]
```

RelicDig puts each file in a tier by its `'use client'` and `'use server'` lines and Next.js's file names (`page`, `layout`, `route`, …); a module both sides use is counted in each, with its own IDs. It works with `next dev` (Turbopack or `--webpack`) and with `next start` after `next build`, with `productionBrowserSourceMaps: true` in next.config. Production builds lose some frontend blocks to the minifier (an inlined function, an `if`/`else` turned into `?:`). With more than one worker, give each `next dev` its own `distDir`. Details: [Next.js](docs/configuration.md#nextjs), and what has and has not been run: [known limits](docs/status.md#known-limits-of-this-build).

### Python

With `runtime: python` RelicDig measures a Python backend, such as FastAPI, per test with coverage.py; the app needs no change. Install `coverage>=7.4` in the app's environment and start one process with no reloader. [`examples/shop-python`](examples/shop-python) is the shop with a FastAPI backend under uvicorn:

```yaml
backend:
  name: api
  root: app
  runtime: python
  start: python -m uvicorn app.main:app --port ${PORT} --workers 1
  routes: [/api]
```

Details: [Python backends](docs/configuration.md#python-backends) and [decision 0012](docs/decisions/0012-python-backends.md).

### C# and .NET

For an ASP.NET Core (or any .NET) backend, point `entry` at its project; for C# tests, use `runner: dotnet`. RelicDig builds the backend once with a probe at the start of every method, lambda and branch, into its own folder (your files, `bin/` and `obj/` stay untouched), then runs each C# test alone with `dotnet test`. You need the .NET SDK 8 or later. [`examples/shop-dotnet`](examples/shop-dotnet) is the same shop as an ASP.NET Core minimal API with Playwright for .NET tests on NUnit:

```yaml
backend: { name: api, root: backend, runtime: dotnet, entry: backend/Shop.Api.csproj, routes: [/api], env: { ASPNETCORE_ENVIRONMENT: Development } }
e2e:     { root: tests, runner: dotnet }
```

```text
$ relicdig run
[3/5] Starting stack
      building backend api (dotnet): 3 C# files, 16 blocks with probes
      built in 1.5 s
      backend api (dotnet) on 127.0.0.1:53827
      gateway http://127.0.0.1:53831
[4/5] Running tests
  ✓ passed  CheckoutTests › guest pays with card         1048 ms  fe  3/10  be  5/16  1 req
  ✗ failed  CheckoutTests › declined card shows error    2913 ms  fe  3/10  be  4/16  1 req
  ✓ passed  CheckoutTests › empty card number blocked     870 ms  fe  3/10  be  0/16  0 req
  ✓ passed  CouponTests › apply valid coupon              709 ms  fe  4/10  be  2/16  1 req
  ✓ passed  CouponTests › reject expired coupon           735 ms  fe  4/10  be  3/16  1 req
[5/5] Writing results
5 tests · 4 passed · 1 failed · frontend 9/10 blocks · backend 9/16 blocks · 18.5 s
```

How the probes are placed, and how RelicDig finds out whether a lambda returns a value or is an expression tree: [decision 0010](docs/decisions/0010-csharp-dotnet.md).

Each run goes to `.relicdig/runs/<run-id>/`:

| Output | Format | Use |
| --- | --- | --- |
| `results.json` | JSON, [schema v1](schema/results.v1.json) | The contract for every report and integration: files, blocks, tests, per-test coverage, requests, run telemetry. |
| `report/index.html` | Static HTML | The offline report shown above. |
| `lcov.info` | LCOV | One `TN:` section per test plus a merged section; checked with `genhtml` (lcov 2) in CI. |
| `cobertura.xml` | Cobertura | CI dashboards; validated against the coverage-04 DTD in CI. |
| `summary.md` | Markdown | PR comments and chat. |
| `suggestions.json` | JSON | AI-suggested tests, when asked for. |
| `impact.json` | JSON | The tests a change needs, after `relicdig impact`; the report gains an Impact view. |

## AI-suggested tests

With an `ai` block in the config, `relicdig suggest` (or `relicdig run --suggest`) sends the run's gaps to a model you choose, checks its answer and adds the drafts to the report.

```yaml
ai:
  provider: testrelic          # testrelic | anthropic | openai | ollama | openrouter | openai-compatible
  model: ostra-pro             # required for openai, ollama, openrouter, openai-compatible
  api_key_env: OSTRA_API_KEY   # the key is read from this variable, never from this file
  send: snippets               # or outline: names and line ranges, no code
```

```text
$ relicdig suggest
[1/3] Loading run 20261213T220007Z-48a19d
[2/3] Asking model
      testrelic · ostra-pro · 9 gaps, 2 test files, 2 routes (7.0 KB)
      8 back in 51.3 s · kept 8
      would reach 9 of 9 gaps · 2,212 in / 4,366 out tokens
[3/3] Writing report
8 suggested tests for run 20261213T220007Z-48a19d
```

| AI Model | `provider` | Default model | Key variable |
| --- | --- | --- | --- |
| [Ostra](https://testrelic.ai) | `testrelic` | `ostra-pro` | `OSTRA_API_KEY` |
| Claude (Anthropic) | `anthropic` | `claude-opus-5-5` | `ANTHROPIC_API_KEY` |
| OpenAI | `openai` | set `model` | `OPENAI_API_KEY` |
| Ollama (local) | `ollama` | set `model` | none |
| OpenRouter | `openrouter` | set `model` | `OPENROUTER_API_KEY` |
| Any OpenAI-compatible router or gateway | `openai-compatible` | set `model` and `base_url` | the one you name |

- **The answer is untrusted.** It must match a JSON schema ([`schema/suggestions.v1.json`](schema/suggestions.v1.json)); suggestions that name gaps the run does not have are dropped; file paths must stay inside your test folder. The drafts are shown, never run or written into your project.
- **You see what is sent.** The prompt is saved as `suggestions/prompt.md` and shown in the report. `--dry-run` writes the prompt and sends nothing.
- **A failed model call never fails a run.** The failure is recorded and shown in the report with a fix.

Details: [configuration](docs/configuration.md#ai-suggested-tests) and [decision 0007](docs/decisions/0007-ai-suggested-tests.md).

## CI and pull requests

```sh
relicdig run --yes --fail-on tests,threshold   # exit 1 on a failed test, 4 below a coverage threshold
relicdig publish                               # one summary comment on the pull request, edited on each run
npx playwright test --pass-with-no-tests --grep "$(relicdig -q impact --base origin/main --run baseline/results.json)"
```

- **`publish`** finds the pull or merge request in GitHub Actions, GitLab CI, Bitbucket Pipelines or Azure Pipelines and posts the result, how many changed lines a test ran, the changed blocks no test reaches, the tests that exercise the change and the failed tests. Later runs edit the same comment. It never contains source code.
- **`impact`** compares the checkout (or `--head`) with `--base`, maps the changed lines to blocks and selects every test whose coverage in a baseline run (such as the last run on the main branch) includes one. A change it cannot map, such as a new file or a config change, selects every test and says why. When it selects no test, the pattern matches none, so Playwright needs `--pass-with-no-tests`; `-q` keeps progress lines out of the pattern.

Workflows for all four CI systems, with the tokens and permissions each needs: [CI and pull requests](docs/ci.md).

## Architecture

One process orchestrates everything: no daemon, no service, no agent to install.

```mermaid
flowchart LR
    CLI["relicdig<br/>one Rust executable"]
    CLI -- "1 scan" --> SRC[("your source<br/>blocks + lines")]
    CLI -- "2 start with coverage<br/>(V8, coverage.py or .NET probes)" --> BE["your backend<br/>Node.js, Python or .NET"]
    CLI -- "3 one test at a time<br/>E2E_BASE_URL = gateway" --> PW["your Playwright suite<br/>JS, TS or C#"]
    PW --> BR["browser"]
    BR -- "pages, JS, API calls" --> GW["gateway<br/>serves or proxies the frontend<br/>instruments its JS<br/>proxies the API + traceparent"]
    GW --> BE
    GW -- "4 browser block hits<br/>+ requests per test" --> CLI
    BE -- "4 coverage per test<br/>(V8 inspector, Python agent or .NET probe)" --> CLI
    CLI -- "5 correlate" --> OUT["results.json · HTML report<br/>LCOV · Cobertura · summary.md"]
    CLI -. "6 optional, after the run" .-> AI["model you choose<br/>suggested tests"]
```

Around every test:

1. **Reset:** RelicDig opens a window for the test in the gateway and resets the backend's coverage counters (V8's for Node, coverage.py's for Python, the probe's for .NET).
2. **Run:** It runs exactly one test against the gateway's URL (Playwright, or `dotnet test` for C#). With `--workers N`, N independent stacks do this side by side.
3. **Frontend:** The gateway serves your frontend, or fronts your dev server, with a counter at the top of every block it can map to your files, so the browser reports the blocks it ran.
4. **Backend:** The gateway forwards backend routes with a W3C `traceparent` for the test.
5. **Settle:** After the test, a settle window waits until no request is in flight and nothing has happened for `settle_ms`, so work that finishes after the response (a receipt sent 50 ms later) belongs to the test that caused it.
6. **Read:** RelicDig reads the backend's coverage and the browser's hits, maps both onto the scanned blocks and lines (through source maps for TypeScript and bundled code), and writes the test's record.

| Crate | Role |
| --- | --- |
| `relicdig` | The CLI and run orchestration. |
| `rd-config` | YAML, JSON and TXT configuration with every problem reported at once. |
| `rd-scan` | tree-sitter scanner for JS, TS, JSX, TSX, Python and C#: blocks with stable IDs, line rules. |
| `rd-gateway` | Serves static frontends or fronts a dev server, instruments the JavaScript (through source maps in proxy mode, webpack's `eval` modules and Next.js's hot-reload updates included), proxies backend routes, per-test windows. |
| `rd-srcmap` | Source maps: decodes flat and index maps (Turbopack's `sections`), looks up where generated code came from, and tells what kind of path each source is; used by the gateway, the collectors and the correlator. |
| `rd-collect` | Node: V8 precise coverage over the inspector protocol, with bundled scripts kept by their source maps (Next.js). Python: coverage.py through an agent in the app. .NET: probes built into the app. Docker: the Node and Python collectors attached to Compose services. |
| `rd-runner` | The Playwright adapters (one process per test, or one per stack in fixture mode) and `dotnet test`. |
| `rd-correlate` | Raw ranges into per-test blocks and lines, through inline source maps and the map files of bundled servers. |
| `rd-model` | `results.json` and `suggestions.json` types and schemas. |
| `rd-report` | HTML, LCOV, Cobertura and Markdown. |
| `rd-suggest` | AI-suggested tests: prompt, providers, answer checks. |
| `rd-publish` | `impact` (the tests a change needs), CI detection and the pull request comment. |
| `rd-git` | GitHub, GitLab, Bitbucket and Azure DevOps clients, credentials (keychain), the clone cache and worktrees. |

The full architecture covers the system and sequence diagrams, how raw V8 ranges become per-test lines, the data contracts and the security model: **[docs/architecture.md](docs/architecture.md)**.

## What works today

RelicDig v1 was built in [ten milestones](docs/status.md); all ten are done, and v1.0.0 has not been released yet. The [changelog](CHANGELOG.md) lists what is on `main` but not in a release yet; the installers always fetch the latest release. `relicdig doctor` checks that your machine and project have what a run needs.

| Area | Works today | Planned |
| --- | --- | --- |
| Test runner | Playwright (JavaScript, TypeScript); Playwright for .NET on NUnit, MSTest or xUnit (C#, `dotnet test`) | |
| Backend | Node.js: JavaScript, TypeScript through `tsx`, and Next.js server code (Server Components, route handlers, server actions) under `next dev` and `next start`. .NET: C#, such as ASP.NET Core. Python, such as FastAPI, through coverage.py | |
| Frontend | Static frontends served by RelicDig (`serve` mode); dev servers such as Vite, webpack dev server (with source maps, or its default `eval`) and Next.js (`next dev` with Turbopack or webpack, `next start`) in `proxy` mode, mapped back to your `.ts`/`.tsx`/`.jsx` files through source maps, with HMR; `relicdig serve` for a session you click through yourself | Next.js in CI: the `e2e-next` job (Linux, macOS, Windows) is new and has not run yet; so far Next.js has run on Windows only |
| Reports | HTML, `results.json`, LCOV, Cobertura, Markdown, AI-suggested tests; `impact` (tests a change needs) | |
| Pull requests | `publish`: one summary comment per pull or merge request on GitHub, GitLab, Bitbucket Cloud and Azure DevOps, edited on each run | Live tests on GitLab, Bitbucket and Azure DevOps (GitHub runs live on this repository's pull requests; the other three are tested against mock servers) |
| Sources | Local folders; Git repositories on GitHub (and Enterprise Server), GitLab (and self-managed), Bitbucket Cloud and Azure DevOps, fetched by ref into worktrees; tokens from `auth login --with-token`, `RELICDIG_<PROVIDER>_TOKEN` or the CI | Browser login (device flow) without `--client-id`: TestRelic's OAuth apps for GitHub, gitlab.com and Azure DevOps are not registered yet. Live tests against real accounts. Bitbucket Data Center, Azure DevOps Server (v1.x) |
| Scale | Parallel stacks (`--workers N`), fixture mode with `@relicdig/playwright` (installed from a clone of this repository), `--repeat N`, Node and Python backends and the frontend in Docker Compose services | `@relicdig/playwright` on npm. Playwright in a container and .NET backends in Docker |
| Platforms | Windows, macOS, Linux (CI runs on all three) | |
| Install | One-line installers and prebuilt executables for Linux, macOS and Windows; or from source with `cargo install` | Code signing for Windows and macOS, Homebrew and winget (they need the maintainers' accounts and certificates) |

## Install

RelicDig is one self-contained executable written in Rust. Installing it needs no Rust, Node or Python; your suite still needs whatever it needs (for Playwright, Node and its browsers; for a .NET backend or C# tests, the .NET SDK; for a Python backend, `coverage>=7.4` in its environment). Git sources, `impact` and `publish` use git 2.31 or later, and Docker stacks need Docker with Compose v2. `relicdig doctor` checks each of these.

**Linux and macOS**

```sh
curl -fsSL https://is.gd/relicdig | sh
```

**Windows** (PowerShell)

```powershell
irm https://is.gd/relicdig_ps | iex
```

The short links redirect to the installers of the [latest release](https://github.com/testrelic-ai/relicdig/releases/latest): [`relicdig-installer.sh`](https://github.com/testrelic-ai/relicdig/releases/latest/download/relicdig-installer.sh) and [`relicdig-installer.ps1`](https://github.com/testrelic-ai/relicdig/releases/latest/download/relicdig-installer.ps1). They download the prebuilt executable for your platform into `~/.relicdig/bin`, add `trdig` as a short alias for `relicdig`, and add the folder to your `PATH`. Every release also has the archives for each platform with checksums.

From source, with Rust 1.85 or later:

```sh
cargo install --git https://github.com/testrelic-ai/relicdig relicdig
```

See [docs/install.md](docs/install.md) for install options, verifying a download and uninstalling.

## FAQ

### What is per-test end-to-end coverage?

Code coverage measured separately for each end-to-end test, across the browser and the backend at once. Instead of one number for the whole suite, you get, for every test, the exact functions, branches and lines it executed in each tier. That shows what a test really exercises, what no test reaches, and which tests matter for a change.

### How is RelicDig different from Istanbul (nyc), c8 or coverage.py?

Those tools measure one process for a whole run, usually under unit tests. RelicDig runs the end-to-end suite itself, measures the browser and the backend together, and splits the result by test. It writes standard LCOV and Cobertura too, so its output still works with the coverage tools and dashboards you already use.

### How do I install RelicDig without Rust?

Run `curl -fsSL https://is.gd/relicdig | sh` on Linux or macOS, or `irm https://is.gd/relicdig_ps | iex` in PowerShell on Windows. The installer downloads the prebuilt executable for your platform from the latest GitHub release into `~/.relicdig/bin` and adds it to your `PATH`. No Rust, Node or Python is needed.

### Do I need to change my app or my tests?

No. RelicDig starts your backend under its coverage collector and puts a gateway in front of the frontend. The only contract is that your suite reads its base URL from an environment variable (`E2E_BASE_URL` by default). Only the optional fixture mode, which saves Playwright's start-up on every test, needs one import changed in your tests.

### Which languages and frameworks are supported?

Today: Playwright suites in JavaScript, TypeScript or C# (Playwright for .NET on NUnit, MSTest or xUnit); Node.js backends in JavaScript or TypeScript run through `tsx`, and the server code of Next.js apps; .NET backends in C#, such as ASP.NET Core; Python backends, such as FastAPI, measured with coverage.py; static frontends served by RelicDig, and dev servers such as Vite, webpack and Next.js, mapped back to your TypeScript through source maps. Cypress and WebdriverIO suites, and Go, JVM or Rust backends, are not supported in v1.

### Does RelicDig support C# and ASP.NET Core?

Yes. Set `runtime: dotnet` and `entry: path/to/App.csproj` for the backend, and `runner: dotnet` for C# tests. RelicDig builds the app with a probe at the start of every method, lambda and branch, into its own folder, so your files and your `bin/` and `obj/` stay untouched. It resets and reads the probe around every test and runs each C# test alone with `dotnet test`. It needs the .NET SDK 8 or later. See [`examples/shop-dotnet`](examples/shop-dotnet) and [decision 0010](docs/decisions/0010-csharp-dotnet.md).

### Does RelicDig send my code anywhere?

No. RelicDig sends no telemetry, and a run talks to the backends, dev servers and containers it starts through `127.0.0.1` and, in proxy mode, to the dev server at `frontend.proxy.upstream`. The outbound calls it can make are the ones you configure: fetching your Git sources from your own Git provider, posting the summary comment with `publish` (test titles, file paths, line numbers and each failed test's first error line, never code), and the optional model call for suggested tests, to the provider you configured. The prompt is saved for you to read, `send: outline` sends no code, and `--dry-run` sends nothing. API keys are read from an environment variable and never written to disk. See [Security](docs/security.md).

### Which AI models can suggest missing tests? Can I use a local model?

Ostra, Claude, OpenAI, Ollama, OpenRouter, or any OpenAI-compatible router or gateway. For a fully local setup, use Ollama.

### How does it attribute background work that finishes after the response?

Each test ends with a settle window. RelicDig waits until no request is in flight and nothing has happened for `settle_ms` (capped by `max_settle_ms`), so a receipt sent 50 ms after the response is credited to the test that caused it. The report's telemetry shows the settle time per run and any late requests.

### Can the code come from GitHub, GitLab, Bitbucket or Azure DevOps?

Yes. Each of the frontend, backend and tests can be a local folder or a Git repository at a branch, tag or commit, on GitHub (and GitHub Enterprise Server), GitLab (and self-managed GitLab), Bitbucket Cloud or Azure DevOps. Store a token once with `relicdig auth login github --with-token` (it reads the token from stdin and keeps it in your OS keychain), or give CI its token in `RELICDIG_GITHUB_TOKEN`; GitHub Actions' `GITHUB_TOKEN` and Azure Pipelines' `SYSTEM_ACCESSTOKEN` work as they are. Browser login (device flow) for GitHub, GitLab and Azure DevOps needs TestRelic's OAuth apps, which are not registered yet: until then, it needs `--client-id` with an OAuth app you registered. Bitbucket has no browser login and always takes a token. RelicDig keeps one partial clone per repository, checks out each commit as a worktree, records the commit in `results.json`, and never writes a token into a log, a command line or `.git/config`. So far Git sources are tested against mock servers of all four providers, not yet against the real services. See [Git providers](docs/providers.md).

### Does it work in CI?

Yes. RelicDig is one executable with no runtime dependencies; it writes LCOV, Cobertura and a Markdown summary, and its exit codes tell failed tests (1) apart from usage or configuration (2), environment (3), coverage threshold (4) and collector (5) problems. In GitHub Actions, GitLab CI, Bitbucket Pipelines and Azure Pipelines, `relicdig publish` keeps one summary comment up to date on the pull or merge request, and `relicdig impact` prints the Playwright `--grep` pattern for the tests a change needs. The comment is tested live on GitHub; on GitLab, Bitbucket and Azure DevOps so far only against mock servers of their APIs. See [CI and pull requests](docs/ci.md).

### Is RelicDig free? What is the license?

Yes. RelicDig is free and open source under **GPL-3.0-or-later**. The code it places inside your app and reports (the browser prelude, the Node bootloader, the .NET probe and build hook, the Python agent, the Playwright fixture and the report template) is **MIT**, so instrumenting a proprietary app or sharing a report creates no GPL obligations.

## Documentation

The guides live in [`docs/`](docs/) and are also published to the **[wiki](https://github.com/testrelic-ai/relicdig/wiki)** on every merge to `main`.

- [Architecture](docs/architecture.md)
- [Install](docs/install.md)
- [Configuration](docs/configuration.md)
- [Commands](docs/commands.md)
- [Git providers](docs/providers.md)
- [CI and pull requests](docs/ci.md)
- [Security](docs/security.md): how tokens, debugger ports, cloned repositories and reports are protected
- [Changelog](CHANGELOG.md)
- [Build status by milestone](docs/status.md)
- [Design decisions](docs/decisions/)
- [`results.json` schema](schema/results.v1.json)
- [Security policy](SECURITY.md): report vulnerabilities privately to security@testrelic.ai or through GitHub

## License

RelicDig is licensed **GPL-3.0-or-later** ([LICENSE](LICENSE)). The code it places inside your app and reports (the browser prelude, the Node bootloader, the .NET probe and build hook, the Python agent, the Playwright fixture and the HTML report template, under `agents/` and `assets/report/`) is licensed **MIT**, so instrumenting a proprietary app or sharing a report creates no GPL obligations. Run `relicdig about` for the full notice.

Contributions are accepted under the Developer Certificate of Origin; see [CONTRIBUTING.md](CONTRIBUTING.md).

---

<div align="center">

**Developed and maintained by**

<a href="https://testrelic.ai" title="TestRelic AI">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/testrelic-logo-dark.svg">
    <img src="docs/assets/testrelic-logo.svg" alt="TestRelic AI" height="36">
  </picture>
</a>

</div>
