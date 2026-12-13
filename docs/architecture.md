# RelicStratum architecture

RelicStratum is one Rust executable that runs a web app's end-to-end (E2E) suite and records, **per test**, which frontend and backend code that test executed. This page describes every part of it: the components, what happens around each test, how raw signals become per-test coverage, the files it writes, and how AI-suggested tests are made.

- [System overview](#system-overview)
- [What happens around each test](#what-happens-around-each-test)
- [Components (crates)](#components-crates)
- [From raw signals to per-test coverage](#from-raw-signals-to-per-test-coverage)
- [Outputs and data contracts](#outputs-and-data-contracts)
- [AI-suggested tests](#ai-suggested-tests)
- [Security and privacy model](#security-and-privacy-model)
- [Distribution](#distribution)

## System overview

```mermaid
flowchart LR
    subgraph RS["relicstratum (one Rust executable)"]
        CFG["rs-config<br/>load + validate relicstratum.yaml"]
        SCAN["rs-scan<br/>tree-sitter: blocks + line rules"]
        RUN["rs-runner<br/>Playwright, one test at a time"]
        GW["rs-gateway<br/>serves + instruments the frontend<br/>proxies backend routes, adds traceparent"]
        COL["rs-collect<br/>V8 precise coverage over the inspector"]
        COR["rs-correlate<br/>per-test blocks and lines"]
        MODEL["rs-model<br/>results.json (schema v1)"]
        REP["rs-report<br/>HTML · LCOV · Cobertura · Markdown"]
        SUG["rs-suggest<br/>AI-suggested tests"]
    end
    SRC[("Your source code")] --> SCAN
    CFG --> SCAN
    RUN -- "one test, base URL = gateway" --> E2E["Your Playwright suite"]
    E2E -- "browser + API calls" --> GW
    GW -- "instrumented JS + block hits" --> BROWSER["Browser"]
    GW -- "/api/* + traceparent" --> BE["Your backend<br/>node --inspect-brk"]
    COL <-->|Chrome DevTools Protocol| BE
    GW --> COR
    COL --> COR
    SCAN --> COR
    COR --> MODEL --> REP
    MODEL --> SUG
    SUG -- "one HTTPS call, after the run" --> LLM["Model you choose<br/>Ostra · Claude · OpenAI · Ollama · OpenRouter · any OpenAI-compatible"]
    SUG --> REP
```

There is no daemon and no service to install: `relicstratum run` starts everything it needs, runs the suite, writes the run folder and stops everything again. The report is a static page that works offline.

## What happens around each test

RelicStratum runs tests one at a time per stack (spawn mode: one Playwright process per test). Around every test:

```mermaid
sequenceDiagram
    autonumber
    participant RS as relicstratum
    participant GW as Gateway
    participant BE as Backend (V8 inspector)
    participant PW as Playwright (one test)
    RS->>GW: open window for test T (new trace id)
    RS->>BE: reset coverage counters (take + discard precise coverage)
    RS->>PW: run T with E2E_BASE_URL = gateway URL
    PW->>GW: page loads, clicks, API calls
    GW-->>PW: frontend JS instrumented with block counters
    GW->>BE: proxied requests, each with a traceparent for T
    PW-->>RS: pass / fail, duration, error
    RS->>RS: settle window: wait until no request is in flight and nothing happened for settle_ms (capped by max_settle_ms)
    RS->>BE: read precise coverage (functions + block ranges, call counts)
    RS->>GW: close window: browser block hits + request log for T
    RS->>RS: correlate into per-file blocks and lines for T, write tests/T.json
```

The settle window is what attributes work that finishes after the response (a receipt sent 50 ms later, a queued job) to the test that caused it. Requests that are still in flight when a window closes are recorded with status `0`; requests that finish after their window closed are counted as late in the run telemetry and never credited to the next test. A backend that crashes marks that test `infra_error` with its log tail and the request that killed it; the backend is restarted, the run continues, and it exits with code 5.

## Components (crates)

| Crate | What it does |
| --- | --- |
| `relicstratum` | The CLI (`init`, `scan`, `run`, `report`, `suggest`, `about`, …), run orchestration, the run folder, exit codes, human and NDJSON output, log redaction. |
| `rs-config` | Loads `relicstratum.yaml` / `.yml` / `.json` / `.txt` into one validated model; every problem is reported at once with file, line and a fix; `${ENV}` expansion. |
| `rs-scan` | Parses JavaScript, TypeScript, JSX, TSX and Python with tree-sitter into **blocks** (functions, methods, callbacks, branches) with stable IDs, and classifies every line (code, neutral, header). Cached by content hash. |
| `rs-gateway` | One HTTP server per stack: serves the frontend and injects block counters into the JavaScript it serves, forwards backend routes (whole path segments) with a W3C `traceparent` per test, and keeps per-test windows of browser hits and requests. |
| `rs-collect` | Starts each Node backend under `--inspect-brk`, switches on V8 precise coverage (call counts, block coverage) over the Chrome DevTools Protocol before user code runs, resets and reads it around each test, detects crashes. |
| `rs-runner` | The Playwright adapter: lists tests from the JSON reporter, runs exactly one test per process against the gateway, parses outcomes and errors. |
| `rs-correlate` | Turns raw signals into per-test file coverage: paints V8 ranges per byte (UTF-16 aware), maps transpiled scripts (TypeScript via `tsx`) back to the source through inline source maps, applies the line rules. |
| `rs-model` | The data contracts: `results.json` (schema v1) and `suggestions.json`, with JSON Schemas generated from the types. |
| `rs-report` | Writes the offline HTML report, LCOV (one `TN:` section per test plus a merged section), Cobertura and a Markdown summary. |
| `rs-suggest` | AI-suggested tests: numbers the gaps, builds the prompt, calls the provider (OpenAI Chat Completions or Anthropic Messages, streamed), checks the answer. |
| `rs-git`, `rs-publish` | Interfaces for cloud Git sources and PR comments (milestones M6 and M8). |

Agents that run inside your processes are small, MIT-licensed and embedded in the binary: the browser prelude (`agents/browser/prelude.js`) and the Node bootloader (`agents/node/boot.cjs`).

## From raw signals to per-test coverage

**Blocks.** A block is a function, method, callback or branch (`if`/`else`, `switch` case, `catch`, ternary, logical short-circuit). Its ID is stable across edits elsewhere in the file. A test *reached* a block when the block's first statement ran in that test.

**Lines.** Every line is code, neutral or a header. Blank lines, comments, closing braces and module-level code (which runs once at start-up, not per test) are neutral and never counted. A function's header line counts as hit exactly when the function ran. See [decision 0003](decisions/0003-line-and-block-rules.md).

**Backend (V8).** For each test, V8 reports, per script, the ranges of every function and block with a call count. RelicStratum paints those ranges byte by byte (inner ranges override outer ones; offsets are UTF-16 code units, so non-ASCII source is handled) and asks, for each block and line, whether its first code byte was painted with a count above zero. When the backend runs TypeScript through a loader (`NODE_OPTIONS=--import tsx`), the script V8 ran is not the file on disk; RelicStratum reads the script's inline source map and maps each probe from the `.ts` file into the script ([decision 0008](decisions/0008-typescript-backends.md)).

**Frontend (gateway).** The gateway rewrites the JavaScript it serves so that each block increments a counter (`__rs(file, block)`), and the browser prelude posts hits to the gateway, which files them under the open test window.

**Per test, per file.** The result is, for every test and every file it touched: the blocks it reached, the lines it hit and the lines it missed. The union over all tests drives the Coverage and Gaps views.

## Outputs and data contracts

```text
.relicstratum/
├─ runs/<run-id>/              # run-id = UTC timestamp + 6 hex
│  ├─ results.json             # the contract for every report and integration
│  ├─ run.json                 # header written at start; results.json is assembled from it
│  ├─ tests/<test-id>.json     # written as each test finishes (a crash loses one test at most)
│  ├─ suggestions.json         # with `suggest` or `run --suggest`
│  ├─ suggestions/prompt.md  suggestions/response.json
│  ├─ logs/                    # backend, gateway, runner and relicstratum logs
│  ├─ report/index.html  report/data.js
│  └─ lcov.info  cobertura.xml  summary.md
├─ latest                      # points at the newest run
└─ history.json                # per-test durations
```

| File | Format | Use |
| --- | --- | --- |
| `results.json` | JSON, [`schema/results.v1.json`](../schema/results.v1.json) | Everything: files and blocks, tests with status, timing, requests and per-file coverage, run telemetry. Within v1, types only gain optional fields. |
| `report/index.html` | Static HTML + `data.js` | The offline report (below). |
| `lcov.info` | LCOV | One `TN:` section per test and a merged section; branches carry entered / not-entered outcomes. Checked with `genhtml` (lcov 2) in CI. |
| `cobertura.xml` | Cobertura (coverage-04 DTD) | CI dashboards; validated against the DTD in CI. |
| `summary.md` | Markdown | PR comments and chat. |
| `suggestions.json` | JSON | AI-suggested tests for the run; the model's answer follows [`schema/suggestions.v1.json`](../schema/suggestions.v1.json). |

**The HTML report** is the MIT-licensed app in `assets/report/report.html`, in GitHub's Primer style with light and dark themes. Views: Overview (run summary, run telemetry, coverage by file, largest gaps), Tests (filter, sort, pagination), Test detail (error, backend requests with `traceparent`, code this test ran), Coverage (union over all tests, file tree, code search), Gaps (blocks no test reached, with the suggested test per gap) and Suggested tests. Data is loaded with a `<script>` tag (browsers block `fetch` from `file://`); above 50 MB of source, files are split into `data/f_<n>.js` and loaded on demand. A 2,000-test × 3,000-file report opens in about a second.

## AI-suggested tests

```mermaid
flowchart LR
    R["results.json"] --> G["Number the gaps<br/>g1, g2, … largest files first"]
    G --> P["Build the prompt<br/>gap snippets · test files · routes<br/>(send: outline = no code)"]
    P --> D{"--dry-run?"}
    D -- yes --> F["suggestions/prompt.md<br/>nothing sent"]
    D -- no --> C["One streamed HTTPS call<br/>Chat Completions or Messages"]
    C --> K["Check the answer<br/>schema · known gap ids · safe paths"]
    K -- "not usable" --> C
    K --> S["suggestions.json<br/>gain counted from gap ids"]
    S --> H["HTML report<br/>Suggested tests view"]
```

- **Providers:** Ostra (TestRelic), Claude (Anthropic Messages), OpenAI, Ollama, OpenRouter, and any OpenAI-compatible router or gateway (`provider: openai-compatible` with a `base_url`). Two wire formats cover all six; requests are plain HTTPS from the binary, with no SDK.
- **The answer is untrusted:** it must match `schema/suggestions.v1.json`; a suggestion that points at a gap id the run doesn't have is dropped and listed; file paths must stay inside the test folder; every string is escaped in the report; the drafts are never run or written into your project. If the answer can't be used, the model is asked once more with the reason.
- **Failures never change a run's exit code**; they are recorded in `suggestions.json` and shown in the report.

Details: [decision 0007](decisions/0007-ai-suggested-tests.md) and [configuration](configuration.md#ai-suggested-tests).

## Security and privacy model

- **No network by default.** `run` talks only to processes on `127.0.0.1`. The only outbound call RelicStratum ever makes is the model call of `suggest` / `run --suggest`, to the provider you configured.
- **Keys** are read from the environment variable named in `ai.api_key_env`, sent only in a request header, and never written to the config, results, report, prompt file or logs (logs redact tokens).
- **What a model sees** is saved verbatim as `suggestions/prompt.md` and shown in the report; `send: outline` sends names and line ranges only; `--dry-run` sends nothing.
- **The report** makes no network requests and needs no server; `--redact-source` leaves source code out of it.
- **Your processes** run with the agents only: the browser prelude and the Node bootloader, both MIT-licensed, so instrumenting a proprietary app creates no GPL obligations.

## Distribution

One static executable per platform (Windows with a static C runtime, macOS, Linux musl), built with cargo-dist; the agents and the report template are embedded with `include_str!`. TLS uses rustls with the ring provider. See [install](install.md) and [decision 0004](decisions/0004-distribution.md).
