# Commands

The command is `relicdig`; the installers also add `trdig`, a short alias for it, so `trdig run` is `relicdig run`.

All commands print human-readable output by default and an NDJSON event stream with `--json` (`run_started`, `source_resolved`, `scan_done`, `stack_ready`, `test_started`, `test_finished`, `suggest_started`, `suggest_finished`, `report_written`, `run_finished`, `error`; and for Git, `auth_login`, `auth_account`, `auth_logout`, `repo` and `cache_cleaned`). A Git source's `source_resolved` carries its provider, host, repo, ref, commit and worktree.

**Global flags:** `-c, --config PATH` · `-v` / `-q` · `--color auto|always|never` · `--json` · `--run-dir PATH` · `--log-file PATH`. Every flag can also be set with an environment variable: `RELICDIG_` plus the flag name in upper case (`RELICDIG_WORKERS=2`).

| Command | Status | What it does |
| --- | --- | --- |
| `init [--format yaml\|json\|txt] [--fe PATH] [--be PATH] [--tests PATH] [--force]` | ✅ | Writes a starter config, guessing folders, the backend runtime (a `.csproj` means .NET) and the runner (a C# test project means `dotnet`) |
| `init --from-git [--format yaml\|json\|txt]` | ✅ | Lists the repositories of a logged-in provider, asks which one holds the frontend, the backend and the tests (numbered prompts; needs a terminal), fetches them and guesses the folders in each |
| `scan` | ✅ | Validates the config, resolves sources and lists files, blocks and tests; runs nothing from your project (`-v` lists every block) |
| `run [--filter TEXT] [--open] [--fail-on tests,threshold] [--min-frontend-blocks PCT] [--min-backend-blocks PCT] [--settle-ms N] [--keep-raw] [--no-report] [--redact-source] [--yes]` | ✅ | Runs the suite with coverage and writes all reports |
| `run --workers N`, `--mode spawn\|fixture`, `--repeat N` | ✅ | N stacks side by side, tests dealt longest first; one Playwright process per stack with [`@relicdig/playwright`](configuration.md#parallel-stacks-fixture-mode-and-repeats); every test N times, with blocks that differ between runs flagged |
| `run --ref SOURCE=REF` | ✅ | Checks out another branch, tag or SHA of one Git source for this run (repeatable) |
| `run --yes` | ✅ | Runs the install, start and test commands of Git sources without asking (for CI); see [running code from a repository](providers.md#how-repositories-are-fetched) |
| `run --suggest` | ✅ | After the run, asks the config's `ai` model for missing tests and puts them in the report (a failure only warns) |
| `report [--run ID\|latest] [--format ...] [--redact-source]` | ✅ | Rebuilds outputs from a stored run; `--format markdown` also prints the summary |
| `suggest [--run ID\|latest] [--dry-run] [--provider P] [--model M] [--base-url URL] [--open] [--redact-source]` | ✅ | Asks a model for the tests a stored run is missing and rebuilds its HTML report; `--dry-run` saves the prompt and sends nothing; the flags override the `ai` block for one call |
| `serve` | ✅ | Starts one stack with no runner and records everything you do in the browser through the gateway as one "manual session"; press Enter (or Ctrl+C) to stop and write the reports |
| `impact --base REF [--head REF] [--run ID\|latest\|FILE] [--print grep\|files\|json]` | ✅ | Tests whose recorded coverage touches the blocks changed between two refs (or a ref and the working tree), as a Playwright `--grep` pattern, `file:line` list or JSON; anything it cannot map selects every test and says why ([CI and pull requests](ci.md#run-only-the-tests-a-change-needs)) |
| `publish [--pr N] [--run ID\|latest\|FILE] [--base REF] [--dry-run]` | ✅ | Posts the run's summary on the pull or merge request (GitHub, GitLab, Bitbucket, Azure DevOps; CI detected automatically) and edits that same comment on later runs ([CI and pull requests](ci.md#comment-on-the-pull-request)) |
| `auth login PROVIDER [--host H] [--with-token] [--client-id ID] [--insecure-storage]` | ✅ | Logs in to `github`, `gitlab`, `bitbucket` or `azure`: device flow, or a token read from stdin with `--with-token`; stored in the OS keychain, or with `--insecure-storage` in a file only you can read |
| `auth status` | ✅ | Provider, host, login, scopes, expiry and storage of each credential, and the variables that override them; never prints a token |
| `auth logout PROVIDER [--host H]` | ✅ | Removes the stored logins for that host |
| `repos list PROVIDER [--org O] [--host H]` | ✅ | Repositories the credential can read (`--org`: organisation, group, workspace or Azure DevOps organization) |
| `sources sync` | ✅ | Fetches every Git source at its ref into `.relicdig/work/` and prints the commits (`scan` and `run` do this too) |
| `cache clean [--repos] [--runs --keep N]` | ✅ | `--repos` removes the cached clones; `--runs` removes all but the newest N runs (default 5) and the worktrees no kept run uses |
| `doctor [--start]` | ✅ | Checks git, node, Playwright and its browser, Python with coverage.py and the single-process start command, the .NET SDK, ports, the config, Git sources' credentials and refs, Docker and Compose, service workers, source maps and per-worker env, and prints a fix for each problem (exit 3 when something must be fixed). `--start` also starts the stack once |
| `about` | ✅ | License, warranty notice, source URL, third-party notices |
| `completions SHELL` | ✅ | Shell completions (bash, zsh, fish, powershell, elvish) |

`run --gateway-host IP` makes the gateway listen on another address (for a browser in a container); anything but loopback prints a warning, see [Security](security.md).

Git sources, logins, CI tokens and self-hosted servers are covered in **[Git providers](providers.md)**.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | One or more tests failed (when `--fail-on` includes `tests`, the default) |
| 2 | Usage or config error (also a Git repository or ref that does not exist or the credential cannot see, and remote commands a non-interactive run has not been allowed to run with `--yes`) |
| 3 | Environment problem: a tool, browser, port or credential is missing or rejected (also `suggest` when the model call fails) |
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
├─ work/<source>@<sha12>/      # Git sources: one worktree per source and commit
├─ work/state.json             # what the last sync checked out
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
