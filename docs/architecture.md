# RelicDig architecture

RelicDig is one Rust executable that runs a web app's end-to-end (E2E) suite and records, **per test**, which frontend and backend code that test executed. This page describes every part of it: the components, what happens around each test, how raw signals become per-test coverage, the files it writes, and how AI-suggested tests are made.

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
    subgraph RS["relicdig (one Rust executable)"]
        CFG["rd-config<br/>load + validate relicdig.yaml"]
        SCAN["rd-scan<br/>tree-sitter: blocks + line rules"]
        RUN["rd-runner<br/>Playwright or dotnet test, one test at a time"]
        GW["rd-gateway<br/>serves or fronts the frontend, instruments it<br/>proxies backend routes, adds traceparent"]
        COL["rd-collect<br/>Node: V8 precise coverage<br/>.NET: probes built into the app<br/>Python: coverage.py agent"]
        COR["rd-correlate<br/>per-test blocks and lines"]
        MODEL["rd-model<br/>results.json (schema v1)"]
        REP["rd-report<br/>HTML · LCOV · Cobertura · Markdown"]
        SUG["rd-suggest<br/>AI-suggested tests"]
    end
    SRC[("Your source code")] --> SCAN
    CFG --> SCAN
    RUN -- "one test, base URL = gateway" --> E2E["Your E2E suite<br/>Playwright · Playwright for .NET"]
    E2E -- "browser + API calls" --> GW
    GW -- "instrumented JS + block hits" --> BROWSER["Browser"]
    GW -- "/api/* + traceparent" --> BE["Your backend<br/>Node under the inspector<br/>.NET built with probes<br/>Python with the agent"]
    COL <-->|"inspector (Node) · probe (.NET) · agent (Python), 127.0.0.1"| BE
    GW --> COR
    COL --> COR
    SCAN --> COR
    COR --> MODEL --> REP
    MODEL --> SUG
    SUG -- "one HTTPS call, after the run" --> LLM["Model you choose<br/>Ostra · Claude · OpenAI · Ollama · OpenRouter · any OpenAI-compatible"]
    SUG --> REP
```

There is no daemon and no service to install: `relicdig run` starts everything it needs, runs the suite, writes the run folder and stops everything again. The report is a static page that works offline.

## What happens around each test

RelicDig runs tests one at a time per stack (spawn mode: one Playwright process per test). Around every test:

```mermaid
sequenceDiagram
    autonumber
    participant RS as relicdig
    participant GW as Gateway
    participant BE as Backend (V8 inspector, .NET probe or Python agent)
    participant PW as Playwright (one test)
    RS->>GW: open window for test T (new trace id)
    RS->>BE: reset coverage counters (V8: take + discard · .NET: RESET · Python: POST /reset)
    RS->>PW: run T with E2E_BASE_URL = gateway URL
    PW->>GW: page loads, clicks, API calls
    GW-->>PW: frontend JS instrumented with block counters
    GW->>BE: proxied requests, each with a traceparent for T
    PW-->>RS: pass / fail, duration, error
    RS->>RS: settle window: wait until no request is in flight and nothing happened for settle_ms (capped by max_settle_ms)
    RS->>BE: read coverage (V8: function and block ranges · .NET: blocks that ran · Python: lines that ran)
    RS->>GW: close window: browser block hits + request log for T
    RS->>RS: correlate into per-file blocks and lines for T, write tests/T.json
```

The settle window is what attributes work that finishes after the response (a receipt sent 50 ms later, a queued job) to the test that caused it. Requests that are still in flight when a window closes are recorded with status `0`; requests that finish after their window closed are counted as late in the run telemetry and never credited to the next test. A backend that crashes marks that test `infra_error` with its log tail and the request that killed it; the backend is restarted, the run continues, and it exits with code 5.

## Components (crates)

| Crate | What it does |
| --- | --- |
| `relicdig` | The CLI (`init`, `scan`, `run`, `report`, `suggest`, `about`, …), run orchestration, the run folder, exit codes, human and NDJSON output, log redaction. |
| `rd-config` | Loads `relicdig.yaml` / `.yml` / `.json` / `.txt` into one validated model; every problem is reported at once with file, line and a fix; `${ENV}` expansion. |
| `rd-scan` | Parses JavaScript, TypeScript, JSX, TSX, Python and C# with tree-sitter into **blocks** (functions, methods, callbacks, branches) with stable IDs, and classifies every line (code, neutral, header). Cached by content hash. Also finds the tests in C# test files (NUnit, xUnit, MSTest). |
| `rd-gateway` | One HTTP server per stack: serves the frontend's files (serve mode) or fronts its dev server (proxy mode, mapping bundler output back through source maps, passing HMR sockets through) and injects block counters into the JavaScript it serves, forwards backend routes (whole path segments) with a W3C `traceparent` per test, and keeps per-test windows of browser hits and requests. |
| `rd-collect` | Node: starts each backend under `--inspect-brk`, switches on V8 precise coverage (call counts, block coverage) over the Chrome DevTools Protocol before user code runs, resets and reads it around each test. .NET: builds the app with a probe call at the start of every block, starts it, and resets and reads the probe around each test. Python: starts the app's own start command with the agent on `PYTHONPATH`, and resets and reads coverage.py through it. Detects crashes for all three. |
| `rd-runner` | Test runner adapters. Playwright: lists tests from the JSON reporter, runs exactly one test per process against the gateway, parses outcomes and errors. `dotnet test`: builds the test project once, runs one C# test per process with a `--filter`, and reads its outcome from a TRX report. |
| `rd-correlate` | Turns raw signals into per-test file coverage: paints V8 ranges per byte (UTF-16 aware), maps transpiled scripts (TypeScript via `tsx`) back to the source through inline source maps, applies the line rules; for Python, turns coverage.py's executed and executable lines into blocks and lines. |
| `rd-model` | The data contracts: `results.json` (schema v1) and `suggestions.json`, with JSON Schemas generated from the types. |
| `rd-report` | Writes the offline HTML report, LCOV (one `TN:` section per test plus a merged section), Cobertura and a Markdown summary. |
| `rd-suggest` | AI-suggested tests: numbers the gaps, builds the prompt, calls the provider (OpenAI Chat Completions or Anthropic Messages, streamed), checks the answer. |
| `rd-git` | Git sources: clients for GitHub (and Enterprise Server), GitLab (and self-managed), Bitbucket Cloud and Azure DevOps (login, refresh, repository lists, ref resolution, PR comments); credentials from the environment, the CI, the OS keychain or an opt-in 0600 file; one partial bare mirror per repository and one worktree per source and commit, through the system `git`. See [Git providers](providers.md). |
| `rd-publish` | Interface for PR comments (milestone M8). |

Agents that run inside your processes are small, MIT-licensed and embedded in the binary: the browser prelude (`agents/browser/prelude.js`), the Node bootloader (`agents/node/boot.cjs`), for .NET the probe (`agents/dotnet/RelicDigProbe.cs`) and the build hook that compiles it into your app (`agents/dotnet/RelicDig.targets`), and for Python the agent that `sitecustomize` loads (`agents/python/`).

## From raw signals to per-test coverage

**Blocks.** A block is a function, method, callback or branch (`if`/`else`, `switch` case, `catch`, ternary, logical short-circuit). Its ID is stable across edits elsewhere in the file. A test *reached* a block when the block's first statement ran in that test.

**Lines.** Every line is code, neutral or a header. Blank lines, comments, closing braces and module-level code (which runs once at start-up, not per test) are neutral and never counted. A function's header line counts as hit exactly when the function ran. See [decision 0003](decisions/0003-line-and-block-rules.md).

**Backend (V8).** For each test, V8 reports, per script, the ranges of every function and block with a call count. RelicDig paints those ranges byte by byte (inner ranges override outer ones; offsets are UTF-16 code units, so non-ASCII source is handled) and asks, for each block and line, whether its first code byte was painted with a count above zero. When the backend runs TypeScript through a loader (`NODE_OPTIONS=--import tsx`), the script V8 ran is not the file on disk; RelicDig reads the script's inline source map and maps each probe from the `.ts` file into the script ([decision 0008](decisions/0008-typescript-backends.md)).

**Backend (.NET).** RelicDig writes a copy of each C# file with `global::RelicDig.Agent.Probe.Hit(file, block);` at the start of every block and builds the app from those copies, into its own folder. No line breaks change, and a `#line` directive keeps the original file names and lines in compiler messages and stack traces. A lambda's expression body is first probed as `return expr;`. If the compiler refuses that, the lambda is a void lambda (probed as `expr;`) or an expression tree (no probe; it counts with its enclosing block). The probe keeps one counter table per process and answers `RESET` and `TAKE` on `127.0.0.1`. A line takes the status of the block that owns it, as on the frontend ([decision 0010](decisions/0010-csharp-dotnet.md)).

**Backend (Python).** RelicDig puts its agent first on `PYTHONPATH`, so the app's Python runs it at start-up through `sitecustomize`. The agent starts coverage.py on the backend root and, in the process that imports the app's code, listens on `127.0.0.1` for RelicDig's reset and read requests. It reports, per file, the lines that ran and the file's statements. A block is hit when a line inside it (outside its nested blocks) ran. A `def` line runs when the definition does, not when the function is called, so it follows its block, as on the other tiers ([decision 0012](decisions/0012-python-backends.md)).

**Frontend (gateway).** The gateway rewrites the JavaScript it serves so that each block increments a counter (`__rd(file, block)`), and the browser prelude posts hits to the gateway, which files them under the open test window. In proxy mode the counters go into the dev server's output, and each one counts for the source block its source map points at ([decision 0011](decisions/0011-proxy-mode.md)).

**Per test, per file.** The result is, for every test and every file it touched: the blocks it reached, the lines it hit and the lines it missed. The union over all tests drives the Coverage and Gaps views.

## Outputs and data contracts

```text
.relicdig/
├─ runs/<run-id>/              # run-id = UTC timestamp + 6 hex
│  ├─ results.json             # the contract for every report and integration
│  ├─ run.json                 # header written at start; results.json is assembled from it
│  ├─ tests/<test-id>.json     # written as each test finishes (a crash loses one test at most)
│  ├─ suggestions.json         # with `suggest` or `run --suggest`
│  ├─ suggestions/prompt.md  suggestions/response.json
│  ├─ logs/                    # backend, gateway, runner and relicdig logs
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

- **No network by default.** `run` talks only to processes on `127.0.0.1`. The only outbound calls RelicDig makes are to the Git provider of a Git source (to resolve its ref and fetch it) and the model call of `suggest` / `run --suggest`, to the provider you configured.
- **Git tokens** come from the environment, the CI, the OS keychain or (opt-in) a 0600 file. They are held as secrets, registered with the log redactor, and reach `git` only as `GIT_CONFIG_*` environment variables, never in argv, URLs or `.git/config`; no repository hook runs, and running a remote repository's commands needs a one-time approval or `--yes`. See [Git providers](providers.md) and [decision 0013](decisions/0013-cloud-git.md).
- **Keys** are read from the environment variable named in `ai.api_key_env`, sent only in a request header, and never written to the config, results, report, prompt file or logs (logs redact tokens).
- **What a model sees** is saved verbatim as `suggestions/prompt.md` and shown in the report; `send: outline` sends names and line ranges only; `--dry-run` sends nothing.
- **The report** makes no network requests and needs no server; `--redact-source` leaves source code out of it.
- **Your processes** run with the agents only: the browser prelude, the Node bootloader, the .NET probe and the Python agent, all MIT-licensed, so instrumenting a proprietary app creates no GPL obligations. The .NET probe and the Python agent listen on `127.0.0.1` only and answer only requests that carry RelicDig's random token. Your C# files are never changed: RelicDig builds from copies under `.relicdig/` into its own output folder.

## Distribution

One static executable per platform (Windows with a static C runtime, macOS, Linux musl), built with cargo-dist; the agents and the report template are embedded with `include_str!`. TLS uses rustls with the ring provider. See [install](install.md) and [decision 0004](decisions/0004-distribution.md).
