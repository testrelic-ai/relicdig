# RelicDig architecture

RelicDig is one Rust executable that runs a web app's end-to-end (E2E) suite and records, **per test**, which frontend and backend code that test executed. This page describes every part of it: the components, what happens around each test, how raw signals become per-test coverage, the files it writes, how AI-suggested tests are made, and how `impact` and `publish` use a run in CI.

- [System overview](#system-overview)
- [What happens around each test](#what-happens-around-each-test)
- [Components (crates)](#components-crates)
- [From raw signals to per-test coverage](#from-raw-signals-to-per-test-coverage)
- [Outputs and data contracts](#outputs-and-data-contracts)
- [AI-suggested tests](#ai-suggested-tests)
- [Test selection and pull request comments](#test-selection-and-pull-request-comments)
- [Security and privacy model](#security-and-privacy-model)
- [Distribution](#distribution)

## System overview

```mermaid
flowchart LR
    subgraph RS["relicdig (one Rust executable)"]
        CFG["rd-config<br/>load + validate relicdig.yaml"]
        GIT["rd-git<br/>Git sources: logins, clone cache<br/>PR comment API"]
        SCAN["rd-scan<br/>tree-sitter: blocks + line rules"]
        RUN["rd-runner<br/>Playwright or dotnet test<br/>one test at a time per stack"]
        GW["rd-gateway<br/>serves or fronts the frontend, instruments it<br/>proxies backend routes, adds traceparent"]
        COL["rd-collect<br/>Node: V8 precise coverage<br/>.NET: probes built into the app<br/>Python: coverage.py agent<br/>local processes or Compose services"]
        COR["rd-correlate<br/>per-test blocks and lines"]
        MAP["rd-srcmap<br/>source maps: flat and index"]
        MODEL["rd-model<br/>results.json (schema v1)"]
        REP["rd-report<br/>HTML · LCOV · Cobertura · Markdown"]
        SUG["rd-suggest<br/>AI-suggested tests"]
        PUB["rd-publish<br/>impact · CI detection<br/>PR comment sections"]
    end
    SRC[("Your source code<br/>local folders")] --> SCAN
    HOST[("GitHub · GitLab<br/>Bitbucket · Azure DevOps")] <-->|"fetch sources · post the PR comment"| GIT
    GIT -- "one worktree per source and commit" --> SCAN
    CFG --> SCAN
    RUN -- "base URL = gateway" --> E2E["Your E2E suite<br/>Playwright · Playwright for .NET"]
    E2E -- "browser + API calls" --> GW
    GW -- "instrumented JS + block hits" --> BROWSER["Browser"]
    GW -- "/api/* + traceparent" --> BE["Your backend<br/>Node under the inspector<br/>.NET built with probes<br/>Python with the agent<br/>local or in Docker Compose"]
    COL <-->|"inspector (Node) · probe (.NET) · agent (Python), 127.0.0.1"| BE
    GW --> COR
    COL --> COR
    SCAN --> COR
    MAP -. "used by" .-> GW
    MAP -. "used by" .-> COL
    MAP -. "used by" .-> COR
    COR --> MODEL --> REP
    MODEL --> SUG
    SUG -- "one HTTPS call, after the run" --> LLM["Model you choose<br/>Ostra · Claude · OpenAI · Ollama · OpenRouter · any OpenAI-compatible"]
    SUG --> REP
    MODEL --> PUB
    PUB -- "comment body" --> GIT
```

There is no daemon and no service to install: `relicdig run` starts everything it needs (backends, a dev server in proxy mode, Docker Compose projects, the gateway, the test runner), runs the suite, writes the run folder and stops everything again. `relicdig serve` starts the same stack with no test runner and records what you do in the browser as one session. The report is a static page that works offline.

## What happens around each test

A **stack** is one gateway with its own backends, dev server and ports. RelicDig runs tests one at a time per stack, so a test's coverage is only the code it caused; `--workers N` starts N stacks side by side. In spawn mode (the default) each test is its own runner process: one Playwright process, or one `dotnet test --filter`. Around every test:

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

The settle window is what attributes work that finishes after the response (a receipt sent 50 ms later, a queued job) to the test that caused it. Requests that are still in flight when a window closes are recorded with status `0`; requests that finish after their window closed are counted as late in the run telemetry and never credited to the next test. A backend that crashes marks that test `infra_error` with its log tail and the request that killed it; the backend is restarted, the run continues, and it exits with code 5. If the same backend or dev server crashes a second time in one stack, that worker stops (counted in `run.telemetry.workers_stopped`); the other workers carry on, and a test no worker was left to run is recorded as `infra_error` with the reason.

**Fixture mode** (`--mode fixture`) runs a stack's tests in one Playwright process (a list too long for one command line runs as several processes in turn). The tests import `test` from the MIT package `@relicdig/playwright`, whose auto fixture calls the gateway's private `test-begin` and `test-end` endpoints around each test; the gateway hands each call to the run and answers once the backends have been reset or read, so the steps above are the same without a process start per test ([decision 0015](decisions/0015-parallel-stacks-and-fixture-mode.md)).

**`--repeat N`** runs each test N times and stores one result per test: the union of the runs' coverage, the first failure's status, every run's status in `repeat_statuses`, and in `nondeterministic` the blocks some runs hit and others did not. Runs that ended in `infra_error` are left out of that comparison.

## Components (crates)

| Crate | What it does |
| --- | --- |
| `relicdig` | The CLI (`init`, `scan`, `run`, `serve`, `report`, `suggest`, `impact`, `publish`, `auth`, `repos`, `sources`, `cache`, `doctor`, `about`, `completions`), run orchestration over one or more stacks (spawn and fixture mode, `--repeat`), Docker Compose projects, the approval of commands from remote sources, the run folder, exit codes, human and NDJSON output, log redaction. |
| `rd-config` | Loads `relicdig.yaml` / `.yml` / `.json` / `.txt` into one validated model; every problem is reported at once with file, line and a fix; `${ENV}` expansion. |
| `rd-scan` | Parses JavaScript, TypeScript, JSX, TSX, Python and C# with tree-sitter into **blocks** (functions, methods, callbacks, branches) with stable IDs, and classifies every line (code, neutral, header). Records each file's `'use client'`, `'use server'` and `import 'server-only'`. Cached by content hash. Also finds the tests in C# test files (NUnit, xUnit, MSTest), and has a mode for bundler output (`scan_generated`) that names blocks as they are named in your files and finds the modules inside `eval("…")` strings. |
| `rd-srcmap` | Source maps v3: finds the map a script names, decodes it (an index map's `sections` come out as one flat map, with a barrier at each section start), looks up where generated code came from, tells what kind of path each source is (`file://`, `webpack://`, `turbopack:///[project]/`, relative, …) and writes a moved map for devtools. Used by the gateway, the Node collector and the correlator. |
| `rd-gateway` | One HTTP server per stack: serves the frontend's files (serve mode) or fronts its dev server (proxy mode, mapping bundler output back through source maps, including webpack's `eval` modules and Next.js's hot-reload updates, rewriting Content-Security-Policy, passing HMR sockets through) and injects block counters into the JavaScript it serves, forwards backend routes (whole path segments) with a W3C `traceparent` per test, keeps per-test windows of browser hits and requests, counts what it instrumented for the run's warnings, and takes fixture mode's `test-begin` and `test-end` calls. |
| `rd-collect` | Node: starts each backend under `--inspect-brk`, switches on V8 precise coverage (call counts, block coverage) over the Chrome DevTools Protocol before user code runs, resets and reads it around each test; keeps the scripts that are your files, and bundled scripts whose source map names one of them (read from a `data:` URL or a map file). .NET: builds the app with a probe call at the start of every block, starts it, and resets and reads the probe around each test. Python: starts the app's own start command with the agent on `PYTHONPATH`, and resets and reads coverage.py through it. Docker: attaches the Node and Python collectors to Compose services through ports published on `127.0.0.1`, maps container paths back to the repository and checks that the containers hold the scanned code. Detects crashes in every case. |
| `rd-runner` | Test runner adapters. Playwright: lists tests from the JSON reporter, runs exactly one test per process against the gateway (or, in fixture mode, a batch of a stack's tests in one process), parses outcomes and errors. `dotnet test`: builds the test project once, runs one C# test per process with a `--filter`, and reads its outcome from a TRX report. |
| `rd-correlate` | Turns raw signals into per-test file coverage: paints V8 ranges per byte (UTF-16 aware), maps transpiled scripts (TypeScript via `tsx`) back to the source through inline source maps and bundled scripts (Next.js) through their maps, with a file's coverage the union over every script built from it, applies the line rules; for the frontend and .NET, turns the block IDs that ran into blocks and lines; for Python, turns coverage.py's executed and executable lines into blocks and lines. |
| `rd-model` | The data contracts: `results.json` (schema v1) and `suggestions.json`, with JSON Schemas generated from the types, and the stable file, block and test IDs (with a scope for a file that two tiers report). |
| `rd-report` | Writes the offline HTML report (with the Impact view once `impact` has used that run), LCOV (one `TN:` section per test plus a merged section), Cobertura and the Markdown summary that is also the pull request comment's body. |
| `rd-suggest` | AI-suggested tests: numbers the gaps, builds the prompt, calls the provider (OpenAI Chat Completions or Anthropic Messages, streamed), checks the answer. |
| `rd-git` | Git sources: clients for GitHub (and Enterprise Server), GitLab (and self-managed), Bitbucket Cloud and Azure DevOps (login, refresh, repository lists, ref resolution, PR comments); credentials from the environment, the CI, the OS keychain or an opt-in 0600 file; one partial bare mirror per repository and one worktree per source and commit, through the system `git`. See [Git providers](providers.md). |
| `rd-publish` | `impact` and `publish`: reads `git diff` output, maps the changed lines to blocks (scanned at the head) and to the tests whose recorded coverage reached them, and builds the Playwright `--grep` pattern; finds the CI system and its pull or merge request (GitHub Actions, GitLab CI, Bitbucket Pipelines, Azure Pipelines, or the Git remote outside CI); builds the comment's change sections. The comment itself goes through `rd-git`. |

Agents that run inside your processes are small, MIT-licensed and embedded in the binary: the browser prelude (`agents/browser/prelude.js`), the Node bootloader (`agents/node/boot.cjs`, which also decides which Node process to measure), for .NET the probe (`agents/dotnet/RelicDigProbe.cs`) and the build hook that compiles it into your app (`agents/dotnet/RelicDig.targets`), and for Python the agent that `sitecustomize` loads (`agents/python/`). Fixture mode's Playwright fixture (`agents/playwright/`, the npm package `@relicdig/playwright`) is the one agent not embedded: your suite installs it as a dependency.

## From raw signals to per-test coverage

**Blocks.** A block is a function, method, callback or branch (`if`/`else`, `switch` case, `catch`, ternary, logical short-circuit). Its ID is stable across edits elsewhere in the file. A test *reached* a block when the block's first statement ran in that test.

**Lines.** Every line is code, neutral or a header. Blank lines, comments, closing braces and module-level code (which runs once at start-up, not per test) are neutral and never counted. A function's header line counts as hit exactly when the function ran. See [decision 0003](decisions/0003-line-and-block-rules.md).

**Backend (V8).** For each test, V8 reports, per script, the ranges of every function and block with a call count. RelicDig paints those ranges byte by byte (inner ranges override outer ones; offsets are UTF-16 code units, so non-ASCII source is handled) and asks, for each block and line, whether its first code byte was painted with a count above zero. When the backend runs TypeScript through a loader (`NODE_OPTIONS=--import tsx`), the script V8 ran is not the file on disk; RelicDig reads the script's inline source map and maps each probe from the `.ts` file into the script ([decision 0008](decisions/0008-typescript-backends.md)).

**Backend (bundled Node servers).** A server such as Next.js runs bundles, not your files: one script holds code of several files, and one file can be in several scripts (Next.js builds Server Components and server-side rendering separately). The bootloader opens the inspector only in the process that runs the app (for Next.js, the `next dev` child or `next start`; `backend[].process` picks another). Then ([decision 0018](decisions/0018-bundled-node-servers-and-nextjs.md)):

```mermaid
flowchart LR
    P["V8 reports a script<br/>(its URL and sourceMappingURL)"] --> K{"one of your files,<br/>or its map names one?"}
    K -- "no" --> S["skipped<br/>its source is never fetched"]
    K -- "yes" --> M["the map: a data: URL or a file next to the script<br/>read once per run, flattened by rd-srcmap"]
    M --> R["MapRemap: each byte of your file<br/>to every script byte built from it"]
    C["V8 ranges for the test"] --> PT["paint each script once"]
    PT --> R
    R --> U["a block ran when any of its bytes ran<br/>union over all scripts of the file"]
    U --> F["per-test blocks and lines"]
```

A map whose `sourcesContent` for a file differs from the file on disk does not count for that file (`source_mismatch`). A file that is also in the frontend, such as a module a Next.js page and its server code share, is reported in each tier, the backend's record with its own IDs (below).

**One file in two tiers.** When a backend scans a file that the frontend or an earlier backend scans too, its copy gets file and block IDs computed with a scope, and its record in `results.json` has `scope: "backend:<name>"`. The two records count apart; LCOV merges them into one `SF` per path, Cobertura counts each (path, line) once in its totals, and the HTML report embeds the source once. For a Next.js app (`frontend.framework`), server-only files leave the frontend and `'use client'` files leave the backend that is the dev server, so only the shared modules are in both.

**Backend (.NET).** RelicDig writes a copy of each C# file with `global::RelicDig.Agent.Probe.Hit(file, block);` at the start of every block and builds the app from those copies, into its own folder. No line breaks change, and a `#line` directive keeps the original file names and lines in compiler messages and stack traces. A lambda's expression body is first probed as `return expr;`. If the compiler refuses that, the lambda is a void lambda (probed as `expr;`) or an expression tree (no probe; it counts with its enclosing block). The probe keeps one counter table per process and answers `RESET` and `TAKE` on `127.0.0.1`. A line takes the status of the block that owns it, as on the frontend ([decision 0010](decisions/0010-csharp-dotnet.md)).

**Backend (Python).** RelicDig puts its agent first on `PYTHONPATH`, so the app's Python runs it at start-up through `sitecustomize`. The agent starts coverage.py on the backend root and, in the process that imports the app's code, listens on `127.0.0.1` for RelicDig's reset and read requests. It reports, per file, the lines that ran and the file's statements. A block is hit when a line inside it (outside its nested blocks) ran. A `def` line runs when the definition does, not when the function is called, so it follows its block, as on the other tiers ([decision 0012](decisions/0012-python-backends.md)).

**Backends in Docker.** For a Node or Python backend in a Docker Compose service, the same collectors attach to the container through ports published on `127.0.0.1`, and the paths V8 and coverage.py report inside the container are mapped back to the repository (`path_map`, or detected) before correlation. Before the tests, RelicDig compares the SHA-256 of every scanned backend file inside the container with the repository and stops the run (exit code 3) when they differ ([decision 0014](decisions/0014-docker-stacks.md)).

**Frontend (gateway).** The gateway rewrites the JavaScript it serves so that each block increments a counter (`__rd(file, block)`), and the browser prelude posts hits to the gateway, which files them under the open test window. In proxy mode the counters go into the dev server's output, and each one counts for the source block its source map points at ([decision 0011](decisions/0011-proxy-mode.md)). Index maps (Turbopack) are flattened by `rd-srcmap`; the modules inside webpack's `eval("…")` strings are decoded, given counters through their own inline maps (or, with no map, matched by block names to the file their `sourceURL` names) and put back; and the module updates Turbopack sends over Next.js's HMR socket get counters on their way to the page. The gateway counts what it served and instrumented, and the run turns those counts into warnings when nothing could be counted ([decision 0017](decisions/0017-index-maps-and-eval-modules.md)).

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
│  ├─ impact.json              # after `impact` on this run
│  ├─ compose.w<N>.override.yml  # Docker Compose stacks: RelicDig's override per worker
│  ├─ raw/                     # only with --keep-raw
│  ├─ logs/                    # backend, dev server, container, gateway, runner and relicdig logs
│  ├─ report/index.html  report/data.js
│  └─ lcov.info  cobertura.xml  summary.md
├─ latest                      # points at the newest run
├─ history.json                # per-test durations (longest-first scheduling)
├─ work/<source>@<sha12>/      # Git sources: one worktree per source and commit
├─ dotnet/<backend>/           # .NET backends: the build with probes
└─ cache/scan/                 # scan cache by content hash
```

| File | Format | Use |
| --- | --- | --- |
| `results.json` | JSON, [`schema/results.v1.json`](../schema/results.v1.json) | Everything: the sources with the commit each resolved to, files and blocks, tests with status, worker, timing, requests and per-file coverage, run telemetry. Within v1, types only gain optional fields; the latest are `scope` on a file record (set when two tiers report the same file, such as `backend:next`), `repeats`, `repeat_statuses` and `nondeterministic` on a test (with `--repeat`), and `overhead_ms` (RelicDig's own mean time per test) and `workers_stopped` in `run.telemetry`. |
| `report/index.html` | Static HTML + `data.js` | The offline report (below). |
| `lcov.info` | LCOV | One `TN:` section per test and a merged section; branches carry entered / not-entered outcomes. Checked with `genhtml` (lcov 2) in CI. |
| `cobertura.xml` | Cobertura (coverage-04 DTD) | CI dashboards; validated against the DTD in CI. |
| `summary.md` | Markdown | Chat and CI summaries. `publish` posts the same summary, plus the change's sections, as the pull request comment. |
| `suggestions.json` | JSON | AI-suggested tests for the run; the model's answer follows [`schema/suggestions.v1.json`](../schema/suggestions.v1.json). |
| `impact.json` | JSON | What `impact` found for a change: the changed blocks, the selected tests with their reasons, and the changed blocks no test covers. |

**The HTML report** is the MIT-licensed app in `assets/report/report.html`, in GitHub's Primer style with light and dark themes. Views: Overview (run summary, run telemetry, coverage by file, largest gaps), Tests (filter, sort, pagination), Test detail (error, backend requests with `traceparent`, code this test ran), Coverage (union over all tests, file tree, code search), Gaps (blocks no test reached, with the suggested test per gap), Suggested tests, and Impact (after `impact`: the tests that cover the change and the changed blocks no test covers). Data is loaded with a `<script>` tag (browsers block `fetch` from `file://`); above 50 MB of source, files are split into `data/f_<n>.js` and loaded on demand. A 2,000-test × 3,000-file report opens in about a second.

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

## Test selection and pull request comments

```mermaid
flowchart LR
    D["git diff from the merge base<br/>to the head or the working tree"] --> C["Changed lines per source<br/>code · tests · other"]
    C --> B["Changed blocks<br/>scanned at the head"]
    R["results.json<br/>a recorded run"] --> M
    B --> M["Tests whose coverage<br/>reached a changed block"]
    M --> I["impact<br/>--grep pattern · file:line · JSON<br/>impact.json + Impact view"]
    M --> P["publish<br/>summary + change sections"]
    P -- "find the comment by its marker,<br/>create it or edit it" --> PR["Pull or merge request<br/>GitHub · GitLab · Bitbucket · Azure DevOps"]
```

- **`impact`** compares two refs (or a ref and the working tree) and selects the tests whose recorded coverage reached a changed block. Block IDs leave line numbers out, so a run recorded on another commit still names the same functions and branches. A changed test file selects its own tests. A change RelicDig cannot tie to blocks (a new code file, a config file such as `package.json`) selects every test and says why; documentation and images select none.
- **`publish`** finds the pull or merge request from the CI system's environment (outside CI, from `origin` and `--pr`), renders the summary with the change's sections (changed lines that ran, changed blocks no test reaches, the tests that ran the change), and keeps one comment per pull request: it finds its own comment by a hidden marker and edits it on later runs.

Details: [decision 0016](decisions/0016-impact-and-publish.md) and the [CI guide](ci.md).

## Security and privacy model

- **No network by default, no telemetry.** `run` talks to the processes it starts on `127.0.0.1` (Compose services through ports published there) and to the dev server at `frontend.proxy.upstream`; the gateway listens on `127.0.0.1` unless `run --gateway-host` says otherwise, with a warning. The only outbound calls RelicDig makes are to Git providers (to resolve and fetch a Git source's ref, and for `auth`, `repos`, `init --from-git`, `doctor` and `publish`) and the model call of `suggest` / `run --suggest`, to the provider you configured.
- **Git tokens** come from the environment, the CI, the OS keychain or (opt-in) a 0600 file. They are held as secrets, registered with the log redactor, and reach `git` only as `GIT_CONFIG_*` environment variables, never in argv, URLs or `.git/config`; no repository hook runs, and running a remote repository's commands needs a one-time approval or `--yes`. See [Git providers](providers.md) and [decision 0013](decisions/0013-cloud-git.md).
- **Keys** are read from the environment variable named in `ai.api_key_env`, sent only in a request header, and never written to the config, results, report, prompt file or logs (logs redact tokens).
- **What a model sees** is saved verbatim as `suggestions/prompt.md` and shown in the report; `send: outline` sends names and line ranges only; `--dry-run` sends nothing.
- **The report** makes no network requests and needs no server; `--redact-source` leaves source code out of it.
- **Your processes** run with the agents only: the browser prelude, the Node bootloader, the .NET probe, the Python agent and, in fixture mode, the Playwright fixture, all MIT-licensed, so instrumenting a proprietary app creates no GPL obligations. The .NET probe and the Python agent listen on `127.0.0.1` only and answer only requests that carry RelicDig's random token. In Docker, the Node inspector and the Python agent listen on `0.0.0.0` inside the container so Docker can forward them, and are published on the host's `127.0.0.1` only; the agent's token is passed to Compose as a variable and never written to the override file. Your C# files are never changed: RelicDig builds from copies under `.relicdig/` into its own output folder.

Each control, with the code that implements it and the tests that check it, is listed in the [security review](security.md).

## Distribution

One static executable per platform (Windows with a static C runtime, macOS, Linux musl), built with cargo-dist and published with SHA-256 checksums, the source archive and GitHub build attestations; the agents and the report template are embedded with `include_str!`. TLS uses rustls with the ring provider. The fixture package `@relicdig/playwright` is not on npm yet: a workflow publishes it after each release once the maintainers' npm token exists, and until then it installs from a clone. The executables are not code-signed yet, and Homebrew and winget packages are planned. See [install](install.md) and [decision 0004](decisions/0004-distribution.md).
