# RelicStratum

RelicStratum runs a web app's end-to-end suite and reports, **for each test**, exactly which frontend and backend code that test executed.

- **What did this test touch?** Every frontend and backend block and line, per test.
- **What does no E2E test reach?** Blocks with zero tests, across all tiers.
- **Which tests should run for this change?** Changed blocks mapped to the tests that ran them.
- **Where did this failing test go wrong?** Frontend versus backend, from the code each tier actually ran.

It needs no changes to your app or tests. The only contract is that the suite reads its base URL from an environment variable (`E2E_BASE_URL` by default).

```text
$ relicstratum run
[1/5] Loading config
[2/5] Scanning code
      1 frontend files (10 blocks), 3 backend files (19 blocks)
[3/5] Starting stack
      backend api (node) on 127.0.0.1:54067
      gateway http://127.0.0.1:54072
[4/5] Running tests
  ✓ passed  checkout › guest pays with card          318 ms  fe  3/10  be  7/19  1 req
  ✗ failed  checkout › declined card shows error    2254 ms  fe  3/10  be  6/19  1 req
  ✓ passed  checkout › empty card number blocked     225 ms  fe  3/10  be  0/19  0 req
  ✓ passed  coupon › apply valid coupon              291 ms  fe  4/10  be  4/19  1 req
  ✓ passed  coupon › reject expired coupon           246 ms  fe  4/10  be  5/19  1 req
[5/5] Writing results
5 tests · 4 passed · 1 failed · frontend 9/10 blocks · backend 11/19 blocks · 17.0 s
```

**Suggested tests.** With an `ai` block in the config, `relicstratum suggest` (or `run --suggest`) asks a model you choose (Ostra, Claude, OpenAI, Ollama, OpenRouter or any OpenAI-compatible router) for the end-to-end tests that would reach the run's gaps, checks the answer and shows the drafts in the report. See [AI-suggested tests](docs/configuration.md#ai-suggested-tests).

## Install

RelicStratum is one self-contained executable written in Rust. It does not need Node, Python or anything else installed for itself; your suite still needs whatever it needs (for Playwright, Node and its browsers).

See [docs/install.md](docs/install.md). From source:

```sh
cargo install --git https://github.com/testrelic-ai/relicstratum relicstratum
```

## Quick start

```sh
cd your-project
relicstratum init          # writes relicstratum.yaml (or --format json|txt)
relicstratum scan          # checks the config, lists blocks and tests; runs nothing
relicstratum run --open    # runs the suite with coverage and opens the HTML report
```

Outputs go to `.relicstratum/runs/<run-id>/`: `results.json`, an offline HTML report (`report/index.html`), `lcov.info` with one `TN:` section per test, `cobertura.xml` and `summary.md`.

## Documentation

- [Install](docs/install.md)
- [Configuration](docs/configuration.md)
- [Commands](docs/commands.md)
- [Build status by milestone](docs/status.md)
- [Design decisions](docs/decisions/)

## How it works

One process orchestrates everything. It scans your code into blocks (functions, methods, callbacks and branches) with stable IDs, starts the backend under a coverage collector (V8 precise coverage over the inspector protocol for Node), and puts a gateway in front of the frontend that instruments the JavaScript it serves. Tests run one at a time; around each test the backend counters are reset and read, the browser's block hits are collected, and a settle window catches work that finishes after the response.

## License

RelicStratum is licensed **GPL-3.0-or-later** ([LICENSE](LICENSE)). The code it places inside your app and reports (the browser prelude, the Node bootloader, the Python agent, the Playwright fixture and the HTML report template, under `agents/` and `assets/report/`) is licensed **MIT**, so instrumenting a proprietary app or sharing a report creates no GPL obligations. Run `relicstratum about` for the full notice.

Contributions are accepted under the Developer Certificate of Origin; see [CONTRIBUTING.md](CONTRIBUTING.md).
