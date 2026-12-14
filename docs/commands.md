# Commands

The command is `relicdig`; the installers also add `trdig`, a short alias for it, so `trdig run` is `relicdig run`.

All commands print human-readable output by default and an NDJSON event stream with `--json` (`run_started`, `source_resolved`, `scan_done`, `stack_ready`, `test_started`, `test_finished`, `suggest_started`, `suggest_finished`, `report_written`, `run_finished`, `error`).

**Global flags:** `-c, --config PATH` · `-v` / `-q` · `--color auto|always|never` · `--json` · `--run-dir PATH` · `--log-file PATH`. Every flag can also be set with an environment variable: `RELICDIG_` plus the flag name in upper case (`RELICDIG_WORKERS=2`).

| Command | Status | What it does |
| --- | --- | --- |
| `init [--format yaml\|json\|txt] [--fe PATH] [--be PATH] [--tests PATH] [--force]` | ✅ | Writes a starter config, guessing folders, the backend runtime (a `.csproj` means .NET) and the runner (a C# test project means `dotnet`) |
| `init --from-git` | M6 | Picks repositories from a logged-in provider |
| `scan` | ✅ | Validates the config, resolves sources and lists files, blocks and tests; runs nothing from your project (`-v` lists every block) |
| `run [--filter TEXT] [--open] [--fail-on tests,threshold] [--min-frontend-blocks PCT] [--min-backend-blocks PCT] [--settle-ms N] [--keep-raw] [--no-report] [--redact-source] [--yes]` | ✅ | Runs the suite with coverage and writes all reports |
| `run --workers N`, `--mode fixture`, `--repeat N` | M7 | Parallel stacks, the Playwright fixture, repeat runs |
| `run --ref SOURCE=REF` | M6 | Overrides a Git source's ref |
| `run --suggest` | ✅ | After the run, asks the config's `ai` model for missing tests and puts them in the report (a failure only warns) |
| `report [--run ID\|latest] [--format ...] [--redact-source]` | ✅ | Rebuilds outputs from a stored run; `--format markdown` also prints the summary |
| `suggest [--run ID\|latest] [--dry-run] [--provider P] [--model M] [--base-url URL] [--open] [--redact-source]` | ✅ | Asks a model for the tests a stored run is missing and rebuilds its HTML report; `--dry-run` saves the prompt and sends nothing; the flags override the `ai` block for one call |
| `serve` | ✅ | Starts one stack with no runner and records everything you do in the browser through the gateway as one "manual session"; press Enter (or Ctrl+C) to stop and write the reports |
| `impact --base REF [--head REF] [--run ID] [--print grep\|files\|json]` | M8 | Tests whose coverage touches changed blocks |
| `publish [--pr N] [--run ID]` | M8 | Posts or updates the PR/MR summary comment |
| `auth login\|status\|logout`, `repos list`, `sources sync`, `cache clean` | M6 | Cloud Git |
| `doctor` | M9 | Checks tools, browsers, ports, credentials and config |
| `about` | ✅ | License, warranty notice, source URL, third-party notices |
| `completions SHELL` | ✅ | Shell completions (bash, zsh, fish, powershell, elvish) |

Commands from later milestones exit with code 2 and say which milestone delivers them.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | One or more tests failed (when `--fail-on` includes `tests`, the default) |
| 2 | Usage or config error |
| 3 | Environment problem: a tool, browser, port or credential is missing (also `suggest` when the model call fails) |
| 4 | A coverage threshold was not met (`--fail-on threshold`) |
| 5 | A collector or the gateway failed during the run (a backend crashed) |
| 130 | Interrupted |

## The run folder

```text
.relicdig/
├─ runs/<run-id>/              # run-id = UTC timestamp + 6 hex
│  ├─ results.json             # the contract for every report and integration
│  ├─ run.json                 # header written at start; results.json is assembled from it
│  ├─ tests/<test-id>.json     # written as each test finishes
│  ├─ raw/                     # only with --keep-raw
│  ├─ logs/backend-<name>-w0.log  logs/gateway.log  logs/runner-<test-id>.log  logs/relicdig.log
│  ├─ suggestions.json         # with `suggest` or `run --suggest`
│  ├─ suggestions/prompt.md  suggestions/response.json
│  ├─ report/index.html  report/data.js
│  └─ lcov.info  cobertura.xml  summary.md
├─ latest                      # symlink to runs/<run-id>; a text file on Windows
├─ history.json                # per-test durations
└─ cache/scan/                 # scan cache by content hash
```

`results.json` follows `schema/results.v1.json` (`relicdig schema` prints it). A run that stops early keeps every finished test; `relicdig report --run <id>` rebuilds `results.json` from `tests/`.

## The HTML report

Open `report/index.html` straight from disk, a CI artifact or any static host; it makes no network requests and works offline. It follows GitHub's Primer look, in light and dark themes (the system setting, or the toggle in the header). Views:

- **Overview**: the run summary (failed tests and where they point), run telemetry (wall time split into test execution, settle windows and start-up; pass rate; blocks reached; backend requests by status; time per test; signals such as dropped hits, late requests and crashes), coverage by file and the largest gaps.
- **Tests**: filter by title or file, by status, sort, and page through (25, 50 or 100 rows).
- **Test detail**: the error (with the call log on demand), backend requests with `traceparent`, the files the test ran with block chips and a code view.
- **Coverage**: the union over all tests, full width, with a file tree. Select a line to see which tests ran it. Search the code with `Ctrl F`: match case, whole word, regular expressions, a filter for lines run or missed, this file or all files, and match marks down the side.
- **Gaps**: blocks no test reached, largest first, with the suggested test for each (copy as Markdown).
- **Suggested tests**: the missing tests a model proposed (`relicdig suggest`): why each is needed, the gaps it reaches, the draft with **Copy test**, the estimated gain, what was sent, and anything dropped. Copy them all as Markdown or as a prompt for a coding agent.
- **Impact** (from `impact`, M8).

Links are URL hashes such as `#test=t_3be0…&file=f_7c1e…&line=28`. Keys: `j`/`k` next or previous test, `/` filter tests, `Enter` open, `[`/`]` previous or next missed line, `Ctrl F` search code. Hit lines show `1×` (or `Nt` for N tests), missed lines `0`, so nothing depends on colour alone.
