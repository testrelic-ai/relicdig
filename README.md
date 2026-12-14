<div align="center">

<a href="https://github.com/testrelic-ai/relicstratum">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/relicstratum-mark-dark.svg">
    <img src="docs/assets/relicstratum-mark.svg" alt="RelicStratum logo" width="60" height="92">
  </picture>
</a>

# RelicStratum

**Per-test end-to-end coverage: the frontend and backend code each E2E test ran.**

RelicStratum is an open-source command-line tool, one self-contained Rust executable, that runs your Playwright end-to-end suite and records, **for every single test**, which browser code and which server code that test executed. It needs no changes to your app or your tests.

[![CI](https://github.com/testrelic-ai/relicstratum/actions/workflows/ci.yml/badge.svg)](https://github.com/testrelic-ai/relicstratum/actions/workflows/ci.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)
[![Written in Rust](https://img.shields.io/badge/written_in-Rust-dea584)](Cargo.toml)
[![Developed by TestRelic AI](https://img.shields.io/badge/developed_by-TestRelic_AI-005D20)](https://testrelic.ai)

**[Website](https://testrelic-ai.github.io/relicstratum/)** · **[Live demo report](https://testrelic-ai.github.io/relicstratum/demo/report/)** · [The report](#the-report) · [Quick start](#quick-start) · [AI-suggested tests](#ai-suggested-tests) · [Architecture](#architecture) · [What works today](#what-works-today) · [FAQ](#faq) · [Docs](docs/)

</div>

## What RelicStratum answers

| Question | How RelicStratum answers it |
| --- | --- |
| **What did this test touch?** | Every frontend and backend block (function, method, callback, branch) and every line the test executed, per test. |
| **What does no E2E test reach?** | Blocks that no test ran, across both tiers, largest first: the Gaps view. |
| **Where did this failing test go wrong?** | Frontend or backend, from the code each tier ran and the responses the backend gave ("points to frontend · backend answered 402"). |
| **Which tests should run for this change?** | Changed blocks map to the tests that ran them; `results.json` already holds the per-test block lists (the `impact` command and PR comments are milestone M8). |
| **Which tests are missing?** | Optionally, a model you choose (Ostra, Claude, OpenAI, Ollama, OpenRouter or any OpenAI-compatible router) drafts the missing tests for the gaps, and RelicStratum checks every draft against the run. |

The only contract with your suite is that it reads its base URL from an environment variable (`E2E_BASE_URL` by default).

## The report

Every run writes an offline HTML report, in GitHub's Primer style, with light and dark themes. It opens from `file://`, makes no network requests and needs no server.

The screenshots below are of [`examples/shop-node`](examples/shop-node) in this repository: a small Node checkout app with five Playwright tests, one of which fails on purpose. The suggested tests came from Ostra Pro.

**Overview:** the run at a glance. It shows where the failing test points, the run telemetry (wall time, pass rate, frontend and backend blocks reached, backend requests), time per test, signals about the run's health, coverage by file and the largest gaps.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/overview-dark.png">
  <img src="docs/images/overview.png" alt="RelicStratum report overview: 1 of 5 tests failed, the failure points to the frontend, run telemetry with 16.5 s wall time, 80% pass rate, 90% of frontend blocks and 57.9% of backend blocks reached, time per test and run signals">
</picture>

<table>
  <tr>
    <td width="50%" valign="top">
      <b>Suggested tests:</b> missing E2E tests drafted by the model you choose for this run's gaps. Each draft lists the gaps it would reach and its gain, which RelicStratum works out itself.<br><br>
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
curl -fsSL https://is.gd/relicstratum | sh     # Linux and macOS
irm https://is.gd/relicstratum_ps | iex        # Windows (PowerShell)

cd your-project
relicstratum init          # writes relicstratum.yaml (or --format json|txt)
relicstratum scan          # checks the config, lists blocks and tests; runs nothing
relicstratum run --open    # runs the suite with coverage and opens the HTML report
```

This is `relicstratum run` on `examples/shop-node`:

```text
$ relicstratum run
[1/5] Loading config
      relicstratum.yaml (yaml), project shop-node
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
      results: .relicstratum/runs/20261213T220007Z-48a19d/results.json
      report:  .relicstratum/runs/20261213T220007Z-48a19d/report/index.html
```

Each run goes to `.relicstratum/runs/<run-id>/`:

| Output | Format | Use |
| --- | --- | --- |
| `results.json` | JSON, [schema v1](schema/results.v1.json) | The contract for every report and integration: files, blocks, tests, per-test coverage, requests, run telemetry. |
| `report/index.html` | Static HTML | The offline report shown above. |
| `lcov.info` | LCOV | One `TN:` section per test plus a merged section; checked with `genhtml` (lcov 2) in CI. |
| `cobertura.xml` | Cobertura | CI dashboards; validated against the coverage-04 DTD in CI. |
| `summary.md` | Markdown | PR comments and chat. |
| `suggestions.json` | JSON | AI-suggested tests, when asked for. |

## AI-suggested tests

With an `ai` block in the config, `relicstratum suggest` (or `relicstratum run --suggest`) sends the run's gaps to a model you choose, checks its answer and adds the drafts to the report.

```yaml
ai:
  provider: testrelic          # testrelic | anthropic | openai | ollama | openrouter | openai-compatible
  model: ostra-pro             # required for openai, ollama, openrouter, openai-compatible
  api_key_env: OSTRA_API_KEY   # the key is read from this variable, never from this file
  send: snippets               # or outline: names and line ranges, no code
```

```text
$ relicstratum suggest
[1/3] Loading run 20261213T220007Z-48a19d
[2/3] Asking model
      testrelic · ostra-pro · 9 gaps, 2 test files, 2 routes (7.0 KB)
      8 back in 51.3 s · kept 8
      would reach 9 of 9 gaps · 2,212 in / 4,366 out tokens
[3/3] Writing report
8 suggested tests for run 20261213T220007Z-48a19d
```

| Provider | `provider` | Default model | Key variable |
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

## Architecture

One process orchestrates everything: no daemon, no service, no agent to install.

```mermaid
flowchart LR
    CLI["relicstratum<br/>one Rust executable"]
    CLI -- "1 scan" --> SRC[("your source<br/>blocks + lines")]
    CLI -- "2 start under V8 coverage" --> BE["your backend<br/>Node.js"]
    CLI -- "3 one test at a time<br/>E2E_BASE_URL = gateway" --> PW["your Playwright suite"]
    PW --> BR["browser"]
    BR -- "pages, JS, API calls" --> GW["gateway<br/>instruments the frontend JS<br/>proxies the API + traceparent"]
    GW --> BE
    GW -- "4 browser block hits<br/>+ requests per test" --> CLI
    BE -- "4 precise coverage per test<br/>(Chrome DevTools Protocol)" --> CLI
    CLI -- "5 correlate" --> OUT["results.json · HTML report<br/>LCOV · Cobertura · summary.md"]
    CLI -. "6 optional, after the run" .-> AI["model you choose<br/>suggested tests"]
```

Around every test:

1. **Reset:** RelicStratum opens a window for the test in the gateway and resets the backend's V8 coverage counters.
2. **Run:** It runs exactly one Playwright test against the gateway's URL.
3. **Frontend:** The gateway serves your frontend with a counter at the top of every block, so the browser reports the blocks it ran.
4. **Backend:** The gateway forwards backend routes with a W3C `traceparent` for the test.
5. **Settle:** After the test, a settle window waits until no request is in flight and nothing has happened for `settle_ms`, so work that finishes after the response (a receipt sent 50 ms later) belongs to the test that caused it.
6. **Read:** RelicStratum reads the backend's precise coverage and the browser's hits, maps both onto the scanned blocks and lines (through inline source maps for TypeScript), and writes the test's record.

| Crate | Role |
| --- | --- |
| `relicstratum` | The CLI and run orchestration. |
| `rs-config` | YAML, JSON and TXT configuration with every problem reported at once. |
| `rs-scan` | tree-sitter scanner for JS, TS, JSX, TSX and Python: blocks with stable IDs, line rules. |
| `rs-gateway` | Frontend instrumentation, backend proxy, per-test windows. |
| `rs-collect` | V8 precise coverage over the inspector protocol. |
| `rs-runner` | The Playwright adapter. |
| `rs-correlate` | Raw ranges into per-test blocks and lines; source maps. |
| `rs-model` | `results.json` and `suggestions.json` types and schemas. |
| `rs-report` | HTML, LCOV, Cobertura and Markdown. |
| `rs-suggest` | AI-suggested tests: prompt, providers, answer checks. |

The full architecture covers the system and sequence diagrams, how raw V8 ranges become per-test lines, the data contracts and the security model: **[docs/architecture.md](docs/architecture.md)**.

## What works today

RelicStratum v1 is being built in [ten milestones](docs/status.md). M0 to M3 are done.

| Area | Works today | Planned |
| --- | --- | --- |
| Test runner | Playwright | |
| Backend | Node.js: JavaScript and TypeScript through `tsx` | Python (M5) |
| Frontend | Static frontends served by RelicStratum (`serve` mode) | Dev servers in proxy mode, source maps, CSP, HMR (M4) |
| Reports | HTML, `results.json`, LCOV, Cobertura, Markdown, AI-suggested tests | `impact` and PR comments (M8) |
| Sources | Local folders | Cloud Git (M6) |
| Scale | Spawn mode, one worker | Workers, Docker, `--repeat` (M7) |
| Platforms | Windows, macOS, Linux (CI runs on all three) | |
| Install | One-line installers and prebuilt executables for Linux, macOS and Windows; or from source with `cargo install` | Code signing, Homebrew and winget (M9) |

## Install

RelicStratum is one self-contained executable written in Rust. Installing it needs no Rust, Node or Python; your suite still needs whatever it needs (for Playwright, Node and its browsers).

**Linux and macOS**

```sh
curl -fsSL https://is.gd/relicstratum | sh
```

**Windows** (PowerShell)

```powershell
irm https://is.gd/relicstratum_ps | iex
```

The short links redirect to the installers of the [latest release](https://github.com/testrelic-ai/relicstratum/releases/latest): [`relicstratum-installer.sh`](https://github.com/testrelic-ai/relicstratum/releases/latest/download/relicstratum-installer.sh) and [`relicstratum-installer.ps1`](https://github.com/testrelic-ai/relicstratum/releases/latest/download/relicstratum-installer.ps1). They download the prebuilt executable for your platform into `~/.relicstratum/bin` and add it to your `PATH`. Every release also has the archives for each platform with checksums.

From source, with Rust 1.85 or later:

```sh
cargo install --git https://github.com/testrelic-ai/relicstratum relicstratum
```

See [docs/install.md](docs/install.md) for install options, verifying a download and uninstalling.

## FAQ

### What is per-test end-to-end coverage?

Code coverage measured separately for each end-to-end test, across the browser and the backend at once. Instead of one number for the whole suite, you get, for every test, the exact functions, branches and lines it executed in each tier. That shows what a test really exercises, what no test reaches, and which tests matter for a change.

### How is RelicStratum different from Istanbul (nyc), c8 or coverage.py?

Those tools measure one process for a whole run, usually under unit tests. RelicStratum runs the end-to-end suite itself, measures the browser and the backend together, and splits the result by test. It writes standard LCOV and Cobertura too, so its output still works with the coverage tools and dashboards you already use.

### How do I install RelicStratum without Rust?

Run `curl -fsSL https://is.gd/relicstratum | sh` on Linux or macOS, or `irm https://is.gd/relicstratum_ps | iex` in PowerShell on Windows. The installer downloads the prebuilt executable for your platform from the latest GitHub release into `~/.relicstratum/bin` and adds it to your `PATH`. No Rust, Node or Python is needed.

### Do I need to change my app or my tests?

No. RelicStratum starts your backend under its coverage collector and puts a gateway in front of the frontend. The only contract is that your suite reads its base URL from an environment variable (`E2E_BASE_URL` by default).

### Which languages and frameworks are supported?

Today: Playwright suites; Node.js backends in JavaScript or TypeScript run through `tsx`; static frontends served by RelicStratum. The scanner already reads JavaScript, TypeScript, JSX, TSX and Python. Python backends and dev-server frontends are next on the [milestone plan](docs/status.md).

### Does RelicStratum send my code anywhere?

Not by default: a run only talks to processes on `127.0.0.1`. The one outbound call it can make is the optional model call for suggested tests, to the provider you configured. The prompt is saved for you to read, `send: outline` sends no code, and `--dry-run` sends nothing. API keys are read from an environment variable and never written to disk.

### Which AI models can suggest missing tests? Can I use a local model?

Ostra, Claude, OpenAI, Ollama, OpenRouter, or any OpenAI-compatible router or gateway. For a fully local setup, use Ollama.

### How does it attribute background work that finishes after the response?

Each test ends with a settle window. RelicStratum waits until no request is in flight and nothing has happened for `settle_ms` (capped by `max_settle_ms`), so a receipt sent 50 ms after the response is credited to the test that caused it. The report's telemetry shows the settle time per run and any late requests.

### Does it work in CI?

Yes. RelicStratum is one executable with no runtime dependencies; it writes LCOV, Cobertura and a Markdown summary, and its exit codes tell failed tests (1) apart from usage or configuration (2), environment (3) and collector (5) problems. PR comments and test impact analysis come with milestone M8.

### Is RelicStratum free? What is the license?

Yes. RelicStratum is free and open source under **GPL-3.0-or-later**. The code it places inside your app and reports (the browser prelude, the Node bootloader, the Python agent, the Playwright fixture and the report template) is **MIT**, so instrumenting a proprietary app or sharing a report creates no GPL obligations.

## Documentation

- [Architecture](docs/architecture.md)
- [Install](docs/install.md)
- [Configuration](docs/configuration.md)
- [Commands](docs/commands.md)
- [Build status by milestone](docs/status.md)
- [Design decisions](docs/decisions/)
- [`results.json` schema](schema/results.v1.json)

## License

RelicStratum is licensed **GPL-3.0-or-later** ([LICENSE](LICENSE)). The code it places inside your app and reports (the browser prelude, the Node bootloader, the Python agent, the Playwright fixture and the HTML report template, under `agents/` and `assets/report/`) is licensed **MIT**, so instrumenting a proprietary app or sharing a report creates no GPL obligations. Run `relicstratum about` for the full notice.

Contributions are accepted under the Developer Certificate of Origin; see [CONTRIBUTING.md](CONTRIBUTING.md).

---

<div align="center">

<a href="https://testrelic.ai">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/testrelic-mark-dark.svg">
    <img src="docs/assets/testrelic-mark.svg" alt="TestRelic AI logo" width="44" height="55">
  </picture>
</a>

**Developed and maintained by [TestRelic AI](https://testrelic.ai)**
</div>
