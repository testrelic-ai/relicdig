# Commands

The command is `relicdig`; the installers also add `trdig`, a short alias for it, so `trdig run` is `relicdig run`.

All commands print human-readable output by default and an NDJSON event stream with `--json` (`run_started`, `source_resolved`, `scan_done`, `dotnet_built`, `stack_ready`, `test_started`, `test_finished`, `suggest_started`, `suggest_finished`, `report_written`, `run_finished`, `impact`, `publish`, `check`, `doctor`, `config_written`, `about`, `warning` and `error`; and from `auth`, `repos` and `cache`: `auth_login`, `auth_account`, `auth_logout`, `repo` and `cache_cleaned`). A Git source's `source_resolved` carries its provider, host, repo, ref, commit and worktree folder (`path`). `test_started` and `test_finished` name the `worker` that ran the test.

**Global flags:** `-c, --config PATH` · `-v, --verbose` (`-vv` debug logs, `-vvv` trace logs) · `-q, --quiet` · `--color auto|always|never` (default `auto`) · `--json` · `--run-dir PATH` (default: `report.out` from the config, `.relicdig`) · `--log-file PATH` · `-h, --help` · `-V, --version`. Most options can also be set with an environment variable, shown in each command's `--help`: `RELICDIG_` plus the option name in upper case, with `_` for `-` (`RELICDIG_WORKERS=2`, `RELICDIG_MIN_FRONTEND_BLOCKS=60`). The exceptions are `report --format` (`RELICDIG_REPORT_FORMAT`), `suggest --provider`, `--model` and `--base-url` (`RELICDIG_AI_PROVIDER`, `RELICDIG_AI_MODEL`, `RELICDIG_AI_BASE_URL`) and `doctor --start` (`RELICDIG_DOCTOR_START`); `-v`, `run --ref`, `impact --print` and the options of `auth login`, `auth logout`, `repos list` and `cache clean` have no variable.

| Command | Status | What it does |
| --- | --- | --- |
| `init [--format yaml\|json\|txt] [--fe PATH] [--be PATH] [--tests PATH] [--force]` | ✅ | Writes a starter config (`--format` default `yaml`; `--force` overwrites an existing one), guessing folders, the backend runtime (a `.csproj` means .NET; `.py` files mean Python, started with `uvicorn`; a TypeScript entry such as `server.ts` is started with `npx tsx`) and the runner (a C# test project means `dotnet`) |
| `init --from-git [--format yaml\|json\|txt] [--force]` | ✅ | Lists the repositories of a logged-in provider, asks which one holds the frontend, the backend and the tests (numbered prompts; needs a terminal), fetches them and guesses the folders in each |
| `scan` | ✅ | Validates the config, resolves sources and lists files, blocks and tests; runs nothing from your project (`-v` lists every block). For a Next.js app it also says how many files each tier left out, and how many files are in two tiers |
| `run [--filter TEXT] [--open] [--fail-on tests,threshold] [--min-frontend-blocks PCT] [--min-backend-blocks PCT] [--settle-ms N] [--keep-raw] [--no-report] [--redact-source]` | ✅ | Runs the suite with coverage and writes all reports. `--filter`: only tests whose full title contains the text. `--fail-on`: `tests`, `threshold` or both, comma-separated (default `tests`). `--min-*-blocks` and `--settle-ms` override `thresholds` and `run.settle_ms`. `--keep-raw` keeps raw V8 dumps, agent snapshots and hit logs in `raw/`; `--no-report` writes only `results.json`; `--redact-source` leaves source code out of the HTML report; `--open` opens it when done (not when `CI` is set) |
| `run --workers N`, `--mode spawn\|fixture`, `--repeat N` | ✅ | N stacks side by side, tests dealt longest first (default `run.workers`, 1); one Playwright process per stack with [`@relicdig/playwright`](configuration.md#parallel-stacks-fixture-mode-and-repeats) (default `run.mode`, `spawn`); every test N times, with blocks that differ between runs flagged |
| `run --ref SOURCE=REF` | ✅ | Checks out another branch, tag or SHA of one Git source for this run (repeatable) |
| `run -y, --yes` | ✅ | Runs the install, start and test commands of Git sources without asking (for CI); see [running code from a repository](providers.md#how-repositories-are-fetched) |
| `run --suggest` | ✅ | After the run, asks the config's `ai` model for missing tests and puts them in the report (a failure only warns) |
| `report [--run ID\|latest] [--format html,json,lcov,cobertura,markdown] [--redact-source]` | ✅ | Rebuilds outputs from a stored run (default `--run latest`; formats default to the config's `report.formats`, all five without a config). Needs no config, and rebuilds `results.json` from `tests/` when a run stopped early; `--format markdown` also prints the summary |
| `suggest [--run ID\|latest] [--dry-run] [--provider P] [--model M] [--base-url URL] [--open] [--redact-source]` | ✅ | Asks a model for the tests a stored run is missing (default `--run latest`) and rebuilds its HTML report; `--dry-run` saves the prompt and sends nothing; the flags override the `ai` block for one call (`--provider`: `testrelic`, `anthropic`, `openai`, `ollama`, `openrouter` or `openai-compatible`) |
| `serve [--yes]` | ✅ | Starts one stack with no runner and records everything you do in the browser through the gateway as one "manual session"; press Enter (or Ctrl+C) to stop and write the reports. `--yes` skips the one-time approval of commands from Git sources, as in `run` |
| `impact --base REF [--head REF] [--run ID\|latest\|FILE] [--print grep\|files\|json]` | ✅ | Tests whose recorded coverage touches the blocks changed between two refs (without `--head`: between `--base` and the working tree, uncommitted and new files included), as a Playwright `--grep` pattern (the default), `file:line` list or JSON; anything it cannot map selects every test and says why. `--run` defaults to `latest`; for a stored run it also writes `impact.json` there and adds the Impact view to its HTML report ([CI and pull requests](ci.md#run-only-the-tests-a-change-needs)) |
| `publish [--pr N] [--run ID\|latest\|FILE] [--base REF] [--dry-run]` | ✅ | Posts the run's summary (default `--run latest`) on the pull or merge request (GitHub, GitLab, Bitbucket, Azure DevOps; the CI job's, detected automatically, or `--pr N` on the `origin` repository) and edits that same comment on later runs. `--base` defaults to the CI job's target branch as `origin/<branch>`; `--dry-run` prints the comment instead of posting it ([CI and pull requests](ci.md#comment-on-the-pull-request)) |
| `auth login PROVIDER [--host H] [--with-token] [--client-id ID] [--insecure-storage]` | ✅ | Logs in to `github`, `gitlab`, `bitbucket` or `azure` with a token read from stdin (`--with-token`), or with an OAuth device flow. The device flow needs an OAuth app's client ID: released builds have none compiled in yet ([why](providers.md#the-oauth-apps-testrelic-registers)), so it works only with `--client-id` of an app you registered; Bitbucket has no device flow. Stored in the OS keychain, or with `--insecure-storage` in a file only you can read |
| `auth status` | ✅ | Provider, host, login, scopes, expiry and storage of each credential, and the variables that override them; never prints a token |
| `auth logout PROVIDER [--host H]` | ✅ | Removes the stored logins for that host (default: the provider's cloud host) |
| `repos list PROVIDER [--org O] [--host H]` | ✅ | Repositories the credential can read (`--org`: organisation, group, workspace or Azure DevOps organization) |
| `sources sync` | ✅ | Fetches every Git source at its ref into `.relicdig/work/` and prints the commits (`scan` and `run` do this too) |
| `cache clean [--repos] [--runs --keep N]` | ✅ | `--repos` removes the cached clones; `--runs` removes all but the newest N runs (default 5; never the run `latest` points at) and the worktrees no kept run uses. One of the two is required |
| `doctor [--start] [--yes]` | ✅ | Checks git, node, Playwright and its browser, Python with coverage.py and the single-process start command, the .NET SDK, ports, the config, Git sources' credentials and refs, Docker and Compose, service workers, the `frontend.sourcemaps` setting, Next.js settings and per-worker env, and prints a fix for each problem (exit 3 when something must be fixed, 2 when the config is invalid). `--start` also starts the stack once (backends, dev server, gateway; .NET backends are built first, as in a run) and stops it, after the same one-time approval as `run` when a backend or the dev server comes from a Git source (`--yes` skips it, for CI) |
| `about` | ✅ | License, warranty notice, source URL, third-party notices |
| `completions SHELL` | ✅ | Shell completions (bash, zsh, fish, powershell, elvish) |

`run --gateway-host IP` makes the gateway listen on another address than the default 127.0.0.1 (for a browser in a container); anything but loopback prints a warning, see [Security](security.md).

**doctor and Next.js.** For the frontend's dev server and every local backend, `doctor` finds the `next` calls behind the start command: `npx next …`, `pnpm exec next …`, `node …/next/dist/bin/next …`, a bare `next` (which is `next dev`), and the scripts that `npm run`, `npm start`, `pnpm`, `yarn` and `bun run` start, read from the nearest `package.json`, through commands joined with `&&`, `||` or `;`. It reads the next.config of the folder Next.js runs in and warns:

- `next dev` with `run.workers` above 1 when next.config does not read `RD_WORKER`: the second worker would stop with "Another next dev server is already running". The fix is the per-worker `distDir` ([recipe](configuration.md#nextjs)).
- `next start` for the frontend when next.config does not set `productionBrowserSourceMaps`: no frontend block could be counted.
- `next build --webpack` in a measured backend's command when next.config does not set `experimental.serverSourceMaps`: no server block could be counted.

With several workers, its "no backend env uses `${RD_WORKER}`" warning leaves out a Next.js backend whose next.config reads `RD_WORKER`.

Git sources, logins, CI tokens and self-hosted servers are covered in **[Git providers](providers.md)**.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | One or more tests failed or timed out (when `--fail-on` includes `tests`, the default) |
| 2 | Usage or config error (also a Git repository or ref that does not exist or the credential cannot see, an `impact --base` or `--head` that is not a commit, a Docker setup RelicDig does not support yet, such as `e2e.docker`, and remote commands a non-interactive run has not been allowed to run with `--yes`) |
| 3 | Environment problem: a tool, browser, port or credential is missing or rejected (also `suggest` when the model call fails, `doctor` when something must be fixed, and a Docker image whose code is not the repository's) |
| 4 | A coverage threshold was not met (`--fail-on threshold`) |
| 5 | A collector or the gateway failed during the run (a backend or the dev server crashed, coverage could not be reset or read, or a .NET backend failed to build) |
| 130 | Interrupted with Ctrl+C (in `serve`, Ctrl+C ends the session normally) |

When more than one applies, `run` exits with the first of 130, 5, 1 and 4.

## Warnings

A run's warnings are kept in `results.json` (`warnings`, each with a `code`, the `file` it is about when there is one, and a `message`) and listed in `summary.md`. The terminal prints them under the summary line (each run-level warning in full, and one line per code for the warnings about files), and the HTML report shows them on its overview. None of them changes the exit code.

| Code | What happened | What to do |
| --- | --- | --- |
| `hits_between_tests` | Browser block hits arrived while no test window was open, and were dropped | Nothing: those hits count for no test |
| `late_requests` | Backend requests finished after their test's settle window closed, and were not given to any test | Raise `run.max_settle_ms` if this is expected |
| `source_mismatch` | The code a backend ran, or a dev server's copy of a file (its source map's `sourcesContent`), differs from the file on disk; that file is not counted from that script | Rebuild, or restart the dev server, so it serves the files RelicDig scanned |
| `source_edited` | Proxy mode: a file changed on disk after the scan (an edit while the stack runs). Its new code was counted by block name, and the report shows the lines of the scanned copy | Nothing; a new run reads the new file |
| `no_sourcemap` | Proxy mode: a script or `eval` module with no usable source map was matched to a file by block names, so lines may be off | Have the dev server write source maps (webpack: a `devtool` such as `source-map`) |
| `not_instrumented` | A page or script got no counters: its `Content-Encoding` could not be decoded, or its code could not be scanned | Check the server's `Content-Encoding` and the file named |
| `not_probed` | .NET: a block could not take a probe (a lambda used as an expression tree, for example); it counts as run when its enclosing block runs | Nothing |
| `frontend_not_instrumented` | Proxy mode: the gateway served scripts but put counters in none, so no frontend block could be hit. The message counts the scripts by reason (library code, no map, map unreadable, map sources not under `root`, …) | The message names the fix: for Next.js chunks with no map, `productionBrowserSourceMaps: true` and a new `next build` |
| `frontend_no_scripts` | Proxy mode: HTML pages were served, but no script came through the gateway | Scripts from another host (a CDN `assetPrefix`, absolute script URLs) bypass the gateway: load them from the app's own origin in tests |
| `frontend_no_hits` | Proxy mode: scripts got counters, but no test hit a frontend block | The page may never have run them: it did not hydrate, or something blocked the prelude's requests to `/__relicdig/` |
| `dev_server_errors` | Requests from the browser to the frontend's dev server failed and were answered 502 (a GET, HEAD or OPTIONS after one retry; other methods are not sent twice); the message lists the first five, by path without the query. Failed requests on a backend route are not counted here: they show as status 502 in the test's `requests` | Tests that needed them may have failed for this reason. `relicdig.log` has each failure with its cause; the dev server's own log is `frontend-w<N>.log` (or the backend's log with `proxy.backend`) |
| `backend_not_measured` | A Node backend has scanned files, but none of the scripts V8 ran in the whole run was one of them or had a source map that named one, so all its blocks count as not run | Check that `root` holds the code the server runs, and set `backend[].process` when a launcher forks the server. For `next build --webpack`, set `experimental.serverSourceMaps: true` |

## The run folder

```text
.relicdig/
├─ runs/<run-id>/                # run-id = UTC timestamp + 6 hex, e.g. 20261214T093000Z-3be0c1
│  ├─ results.json               # the contract for every report and integration
│  ├─ run.json                   # header written at start; results.json is assembled from it
│  ├─ tests/<test-id>.json       # written as each test finishes (with --repeat, once all its runs are in)
│  ├─ raw/<test-id>[-r<N>].json  # only with --keep-raw; -r<N> is the repeat
│  ├─ logs/                      # see below
│  ├─ tmp/                       # the runner's working files
│  ├─ compose.w<N>.override.yml  # Docker stacks: worker N's override (and compose.build.yml)
│  ├─ impact.json                # written by `relicdig impact`
│  ├─ suggestions.json           # with `suggest` or `run --suggest`
│  ├─ suggestions/prompt.md  suggestions/response.json
│  ├─ report/index.html  report/data.js  report/data/f_<n>.js (above 50 MB of source)
│  └─ lcov.info  cobertura.xml  summary.md
├─ latest                        # symlink to runs/<run-id>; a text file on Windows
├─ history.json                  # each test's last duration, for dealing tests to workers
├─ work/<source>@<sha12>/        # Git sources: one worktree per source and commit
├─ work/state.json               # what the last sync checked out
├─ dotnet/<backend>/             # .NET backends: the build with probes
└─ cache/scan/                   # scan cache by content hash
```

Logs, where `w<N>` is the worker index (from 0): `relicdig.log`, `backend-<name>-w<N>.log`, `frontend-w<N>.log` (the dev server), `gateway-w<N>.log` (each test's requests and block hits), `runner-list.log`, `runner-<test-id>.log` (spawn mode) or `runner-w<N>.log` (fixture mode), `install.log` (`e2e.install`), `build-<name>.log` (.NET), and for Docker stacks `docker-<service>-w<N>.log`, `docker-up-w<N>.log`, `docker-down-w<N>.log` and `docker-build.log`.

`results.json` follows `schema/results.v1.json` (`relicdig schema` prints it). Each test records the `worker` that ran it; with `--repeat`, one result per test holds the union of its runs, `repeat_statuses` and the `nondeterministic` blocks. A run that stops early keeps every finished test; `relicdig report --run <id>` rebuilds `results.json` from `tests/`.

## The HTML report

Open `report/index.html` straight from disk, a CI artifact or any static host; it makes no network requests and works offline. It follows GitHub's Primer look, in light and dark themes (the system setting, or the toggle in the header). Views:

- **Overview**: the run summary (mode, workers, failed tests and where they point), run telemetry (wall time split into test execution, settle windows and start-up; pass rate; blocks reached; backend requests by status; time per test; signals such as dropped hits, late requests and crashes), coverage by file and the largest gaps.
- **Tests**: filter by title or file, by status, sort, and page through (25, 50 or 100 rows).
- **Test detail**: the worker that ran it, the error (with the call log on demand), backend requests with `traceparent`, the files the test ran with block chips and a code view.
- **Coverage**: the union over all tests, full width, with a file tree. Select a line to see which tests ran it. Search the code with `Ctrl F`: match case, whole word, regular expressions, a filter for lines run or missed, this file or all files, and match marks down the side.
- **Gaps**: blocks no test reached, largest first, with the suggested test for each (copy as Markdown).
- **Suggested tests**: the missing tests a model proposed (`relicdig suggest`): why each is needed, the gaps it reaches, the draft with **Copy test**, the estimated gain, what was sent, and anything dropped. Copy them all as Markdown or as a prompt for a coding agent.
- **Impact**: after `relicdig impact` on a stored run, the two refs compared, the tests that cover the change and the changed blocks no test covers. In other reports the tab is greyed out.

Links are URL hashes such as `#test=t_3be0…&file=f_7c1e…&line=28`. Keys: `j`/`k` next or previous test, `/` filter tests, `Enter` open, `[`/`]` previous or next missed line, `Ctrl F` search code. Hit lines show `1×` (or `Nt` for N tests), missed lines `0`, so nothing depends on colour alone.
