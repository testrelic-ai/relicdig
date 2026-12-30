# Configuration

One config file describes where the three codebases are (frontend source, backend source, end-to-end tests) and how to start them. It can be YAML, JSON or plain text; all three load into the same typed model. RelicDig looks for `relicdig.yaml`, `.yml`, `.json` or `.txt` in the current folder, or takes `-c PATH`.

Precedence: command-line flags, then `RELICDIG_*` environment variables, then the file, then defaults.

## Short form

All three codebases are local folders, relative to the config file:

```yaml
version: 1
project: acme-shop
frontend: { root: frontend/src }
backend:  { root: backend/src, runtime: node, entry: backend/src/server.js, routes: [/api] }
e2e:      { root: tests }
```

The same in JSON:

```json
{
  "version": 1,
  "project": "acme-shop",
  "frontend": { "root": "frontend/src" },
  "backend": { "root": "backend/src", "runtime": "node", "entry": "backend/src/server.js", "routes": ["/api"] },
  "e2e": { "root": "tests" }
}
```

And in TXT: one `section.key = value` per line, `#` comments, comma-separated lists, list entries by index (`backend.0.runtime = node`), quotes optional:

```text
version = 1
project = acme-shop
frontend.root = frontend/src
backend.root = backend/src
backend.runtime = node
backend.entry = backend/src/server.js
backend.routes = /api
e2e.root = tests
```

### C# and .NET

A .NET backend names its project file in `entry`; RelicDig builds it with probes and starts it (see [decision 0010](decisions/0010-csharp-dotnet.md)). C# tests run with `runner: dotnet`:

```yaml
version: 1
project: acme-shop
frontend: { root: frontend/src }
backend:
  root: src/Shop.Api
  runtime: dotnet
  entry: src/Shop.Api/Shop.Api.csproj
  routes: [/api]
  env: { ASPNETCORE_ENVIRONMENT: Development }   # launchSettings.json is not read
e2e: { root: tests/Shop.E2E, runner: dotnet }     # Playwright for .NET on NUnit, MSTest or xUnit
```

The machine that runs `relicdig run` needs the .NET SDK (8 or later). RelicDig sets `ASPNETCORE_URLS` to the backend's port unless `env` sets it. The C# tests read their base URL from `E2E_BASE_URL`, for example in an NUnit `PageTest`:

```csharp
public override BrowserNewContextOptions ContextOptions() => new()
{
    BaseURL = Environment.GetEnvironmentVariable("E2E_BASE_URL"),
};
```

A C# backend can be tested by a JavaScript or TypeScript Playwright suite too, and C# tests can test a Node backend: the backend's `runtime` and the tests' `runner` are independent.

## Full form

Named sources, each a local path or a Git repository (Git sources arrive in milestone M6), plus the roles that point at them:

```yaml
version: 1
project: acme-shop

sources:
  web:  { git: { provider: github, repo: acme/web, ref: main } }
  api:  { git: { provider: gitlab, host: gitlab.acme.io, repo: platform/api, ref: release/2.4 } }
  e2e:  { path: ../qa-e2e }

frontend:
  source: web
  root: src
  mode: proxy                    # serve | proxy
  proxy:
    start: npm run dev -- --port ${PORT}
    upstream: http://127.0.0.1:${PORT}
    ready: /
  sourcemaps: true

backend:
  - name: api
    source: api
    root: src
    runtime: python              # node | dotnet | python
    start: uvicorn app.main:app --port ${PORT} --workers 1
    routes: [/api, /auth]
    env: { DATABASE_URL: "${API_DB_URL}" }

e2e:
  source: e2e
  root: tests
  runner: playwright
  install: npm ci
  command: npx playwright test
  base_url_env: E2E_BASE_URL

run: { workers: 1, mode: spawn, settle_ms: 300, max_settle_ms: 5000, test_timeout_s: 120 }
report: { out: .relicdig, formats: [html, json, lcov, cobertura, markdown] }
thresholds: { frontend_blocks: 60, backend_blocks: 70 }
```

## Field reference

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `version` | int | 1 | Config schema version; other versions are rejected |
| `project` | string | folder name | Shown in reports and PR comments |
| `sources.<name>.path` | path | | Local folder, relative to the config file |
| `sources.<name>.git` | object | | `provider` (github, gitlab, bitbucket, azure), `host` (self-hosted GitHub/GitLab only), `repo` (`owner/name`; Azure `org/project/repo`), `ref`, `path` (monorepo subfolder), `submodules` |
| `frontend.source` / `.root` | name / path | config folder / required | Codebase and folder whose code is reported |
| `frontend.mode` | `serve` \| `proxy` | `serve` | Serve static files, or front a dev server |
| `frontend.serve.dir`, `.index` | path, string | `root`, `index.html` | Folder served in serve mode |
| `frontend.proxy.start` / `.upstream` / `.ready` | command / URL / path | — / required / `/` | Dev server start command (optional if it is already running), its `http://` URL, and the path polled until it answers 2xx. `${PORT}` in either is a free port per stack |
| `frontend.proxy.ready_timeout_s` | int | 120 | Longest wait for the dev server to answer `ready` (1–1800, like the backend's) |
| `frontend.sourcemaps` | bool | true | Map generated JS back to `root` |
| `frontend.keep_devtools_maps` | bool | false | Proxy mode: keep a rewritten source map on instrumented scripts for the browser's devtools (slower); by default the stale map comment is dropped |
| `backend` | object or list | | One entry per backend process |
| `backend[].name` | string | `backend` | Used in logs and reports |
| `backend[].runtime` | `node` \| `dotnet` \| `python` | required | Python: see [Python backends](#python-backends) |
| `backend[].entry` | path | | Node: started as `node --inspect-brk=... <entry>` (relative to the source). A TypeScript entry works with a loader, e.g. `env: { NODE_OPTIONS: "--import tsx" }`: coverage maps back to the `.ts` files through the loader's inline source maps. .NET (required): the app's `.csproj`, built with probes into `.relicdig/dotnet/<name>/` and started as `dotnet <app>.dll` from the project's folder |
| `backend[].ready_timeout_s` | int | 30 | Longest wait for the backend's inspector (Node) or agent (Python) and its port (raise it for servers that migrate a database at start-up) |
| `backend[].start` | command | | Any start command, run by the shell from the source's folder; Node uses the bootloader. Required for Python ([below](#python-backends)). Not for .NET, which RelicDig builds and starts itself |
| `backend[].port` | int | allocated | Exposed as `${PORT}` |
| `backend[].routes` | list | `[/api]` | Path prefixes forwarded to this backend, matched on whole segments (`/api` never matches `/api.js`) |
| `backend[].env` | map | | Extra env vars; `${RD_WORKER}` is the worker index |
| `e2e.runner` / `.command` / `.install` | enum / command / command | `playwright` / `npx playwright test` / none | `runner: dotnet` runs C# tests with `dotnet test`, one at a time, and takes no `command` |
| `e2e.project` | string | first project | Playwright project to run. With `runner: dotnet`, the test project's `.csproj` (relative to `root`); by default the only one in `root` |
| `e2e.base_url_env` | string | `E2E_BASE_URL` | Env var the suite reads its base URL from |
| `run.workers` / `.mode` / `.settle_ms` / `.max_settle_ms` / `.test_timeout_s` | | 1 / spawn / 300 / 5000 / 120 | |
| `include` / `exclude` | globs | | Applied to the frontend and backend roots |
| `report.out` / `.formats` | path / list | `.relicdig` / all | |
| `thresholds.frontend_blocks` / `.backend_blocks` | percent | none | Used with `--fail-on threshold` |
| `ai.provider` | `testrelic` \| `anthropic` \| `openai` \| `ollama` \| `openrouter` \| `openai-compatible` | none | The model `relicdig suggest` asks for missing tests ([below](#ai-suggested-tests)) |
| `ai.model` | string | per provider | `ostra-pro` for `testrelic`, `claude-opus-5-5` for `anthropic`; required for the rest |
| `ai.api_key_env` | env var name | per provider | Variable the key is read from; never the key itself |
| `ai.base_url` | URL | per provider | API root; required for `openai-compatible` |
| `ai.send` | `snippets` \| `outline` | `snippets` | `outline` sends block names and line ranges only, no code |
| `ai.max_suggestions` / `ai.timeout` | int / duration | 10 / `120s` | Most suggestions kept; longest wait for the model to answer or send the next part |

Defaults always exclude `node_modules`, `dist`, `build`, `.next`, `coverage`, `*.min.js`, `*.d.ts`, test files (`*.spec.*`, `*.test.*`, `__tests__`), C# in `bin/` and `obj/`, generated C# (`*.Designer.cs`, `*.g.cs`), `.gitignore`d files and the e2e root.

## Proxy mode (dev servers)

With `mode: proxy` the gateway fronts your dev or preview server (Vite, Next.js, webpack dev server, `vite preview`) instead of serving files. The browser still talks only to the gateway: it forwards every request, adds the prelude to HTML pages, and puts counters into the JavaScript the dev server returns. Each counter counts for the block in your source file that the script's source map points at, so the report shows your `.tsx`/`.ts`/`.jsx` lines, not bundler output.

```yaml
frontend:
  root: frontend/src
  mode: proxy
  proxy:
    start: npx vite frontend --port ${PORT} --strictPort
    upstream: http://127.0.0.1:${PORT}
    ready: /
```

- **Start command.** RelicDig runs `proxy.start` from the frontend's source folder, one dev server per stack, with `${PORT}`, `RD_WORKER` and `BROWSER=none`, and waits until `ready` answers 2xx. Leave `start` out to use a server that is already running. If the dev server exits during a test, the test is `infra_error` with its log tail and the server restarts once.
- **Source maps.** Inline maps and `sourceMappingURL` files are both read; the dev server must produce them (Vite, Next.js and webpack's `source-map`/`cheap-module-source-map` do). webpack's `eval` devtools cannot be instrumented. A script with no usable map is matched to your file by its block names, with a `no_sourcemap` warning.
- **HMR** works through the gateway: WebSocket upgrades pass straight through. A file you edit during a run is not counted until it matches the file RelicDig scanned again (`source_mismatch` warning).
- **Content-Security-Policy** headers and `<meta>` tags get the prelude's hash and `connect-src 'self'` when they need them.
- **Compression** is handled: RelicDig asks for uncompressed responses and decodes gzip, deflate and br when a server compresses anyway.
- **Service workers** can serve cached, uninstrumented scripts. Set Playwright's `serviceWorkers: 'block'`.
- **Inline `<script>` blocks** in HTML are not instrumented; code in modules is.

`relicdig serve` starts the same stack with no tests: use the app in a browser through the gateway and press Enter to write a report of everything you did. [`examples/shop-vite`](https://github.com/testrelic-ai/relicdig/tree/main/examples/shop-vite) is a Vite + React + TypeScript frontend with a TypeScript backend run by `tsx`; see [decision 0011](decisions/0011-proxy-mode.md).

## Python backends

`runtime: python` measures a Python backend per test with coverage.py ([decision 0012](decisions/0012-python-backends.md)). The app needs no change.

```yaml
backend:
  name: api
  root: app                      # the app's own code: only files under it are measured
  runtime: python
  start: python -m uvicorn app.main:app --port ${PORT} --workers 1
  routes: [/api]
  # env: { RELICDIG_COVERAGE_CONCURRENCY: gevent }   # gevent or eventlet apps only
```

- **Project discovery.** For a project with `app/main.py`, `relicdig init` can generate the command above. Check the module path and change the name after `:` if your ASGI object is named differently.
- **Bytecode cache.** Each measured backend gets a temporary `PYTHONPYCACHEPREFIX` shared with its children. This keeps cached bytecode compiled without debug ranges from hiding executed inline code. The project’s existing cache stays untouched. Avoid overriding the prefix in the start command.
- **coverage.py 7.4 or later** must be installed in the Python environment the start command uses (`pip install "coverage>=7.4"`). Without it the backend stops at start-up with one line that names that Python and the `pip` command to run, and `relicdig run` exits with code 3.
- **The start command** runs through the shell from the source's folder, with `${PORT}` filled in. The server must listen on `127.0.0.1:${PORT}`. RelicDig puts its MIT agent in front of any `PYTHONPATH` you set, so don't start Python with `-I` or `-E`, which ignore `PYTHONPATH`. Unless you set `PYTHONUNBUFFERED`, it is set to `1`, so a crash's last log lines are not lost in a buffer.
- **One process.** RelicDig waits for a process that imports code from `root` and holds the Python socket listening on `${PORT}`. A launcher may live inside `root` and start the server in a child. If a native server bypasses Python socket binding, use a Python socket server such as Uvicorn with `--loop asyncio`. Run one worker and no reloader: `uvicorn --workers 1` without `--reload`, `gunicorn -w 1`, `flask run --no-reload`, `manage.py runserver --noreload`. A second worker is not measured, and the requests it serves are lost from the report.
- **Concurrency.** Threads and asyncio need nothing. gevent and eventlet apps set `RELICDIG_COVERAGE_CONCURRENCY` in the backend's `env` (comma-separated); it becomes coverage.py's `concurrency` option.
- **Lines** come from coverage.py: a line that ran is hit, a statement that didn't run is missed, and module-level code (imports, class bodies, decorators, route registration) is neutral. A `def` line is hit when its function ran. For one-line functions, lambdas and inline branches, use CPython 3.12+ with debug ranges enabled and a free monitoring slot (3 or 4). RelicDig checks which body instructions ran. Without that evidence, shared bodies can appear missed and the agent logs a warning.
- Your own coverage settings (`.coveragerc`, `setup.cfg`, `pyproject.toml`) are not read.

## AI-suggested tests

An `ai` block lets `relicdig suggest` (or `relicdig run --suggest`) ask a model you choose which end-to-end tests are missing. The block alone sends nothing: only those two commands call a model.

```yaml
ai:
  provider: testrelic          # one of the six below
  model: ostra-pro             # required for openai, ollama, openrouter, openai-compatible
  api_key_env: OSTRA_API_KEY   # the key is read from this variable, never from this file
  # base_url: https://…        # override; required for openai-compatible
  send: snippets               # or outline: names and lines, no code
  max_suggestions: 10
  timeout: 120s
```

| Provider | `provider:` | Wire format | Base URL (default) | Key from | Model |
| --- | --- | --- | --- | --- | --- |
| Ostra by TestRelic AI | `testrelic` (the earlier name `ostra` still loads) | Chat Completions | `https://ostra.testrelic.ai/api/v1` | `OSTRA_API_KEY` | `ostra-pro` (default) |
| Claude (Anthropic) | `anthropic` | Messages | `https://api.anthropic.com` | `ANTHROPIC_API_KEY` | `claude-opus-5-5` (default) |
| OpenAI | `openai` | Chat Completions | `https://api.openai.com/v1` | `OPENAI_API_KEY` | required |
| Ollama (local) | `ollama` | Chat Completions | `http://localhost:11434/v1` | none | required: a model you have pulled |
| OpenRouter | `openrouter` | Chat Completions | `https://openrouter.ai/api/v1` | `OPENROUTER_API_KEY` | required: a `vendor/model` id |
| Any other router or gateway (LiteLLM, vLLM, LM Studio, Azure OpenAI, Groq, Together…) | `openai-compatible` | Chat Completions | `base_url` required | the variable you name in `api_key_env` (none: no key is sent) | required |

What is sent: each gap (a block no test reached) with a few lines of context, numbered `g1`, `g2`, …; the run's test files; and the backend routes the run saw. Never sent: environment variables, `.env` files, files outside the configured sources, other runs. The exact prompt is saved as `suggestions/prompt.md` in the run folder and shown in the report; `relicdig suggest --dry-run` writes it without sending anything.

What comes back is checked before anyone sees it: it must match `schema/suggestions.v1.json`, and a suggestion that points at a gap the run doesn't have is dropped (and listed). RelicDig counts each suggestion's gain from the gap ids itself. The drafts are never run or written into your test folder. A failure (missing key, network, provider error) never changes a run's exit code. Requests go out over plain HTTPS from the single `relicdig` binary: no SDK, no Node or Python.

Claude requests use the Messages API with adaptive thinking, `effort: high`, structured output and server-side refusal fallbacks (`fallbacks: "default"`, beta `server-side-fallback-2026-07-01`) on the models that support them. Ostra requests send `x-ostra-session` (one value per run) and `reasoning_effort: medium`.

## Environment variables in values

`${VAR}` is replaced from the environment; `${VAR:-default}` supplies a default; `$${` writes a literal `${`. An unset variable without a default is an error. `${PORT}` and `${RD_WORKER}` are filled in per stack at run time.

## Validation

Every problem is listed at once, each with file, line and a fix:

```text
relicdig.yaml has 3 problems:
  relicdig.yaml:2  frontend.rot: unknown field `rot`
      fix: did you mean `root`?
  relicdig.yaml:5  backend[0]: Node backends need exactly one of `entry` or `start`
      fix: use `entry: path/to/server.js` (started as `node --inspect-brk`), or `start: <command>`
  relicdig.yaml:9  backend[0].env.TOKEN: this value looks like a token or secret; secrets never go in the config file
      fix: put it in an environment variable and write `${MY_TOKEN}` here
```

Checks include: every role points at an existing source and root; exactly one of `entry`/`start` per Node backend and `start` for Python; routes don't overlap or use `/__relicdig/`; proxy mode has `upstream`; serve mode has an index file; no typed-in tokens (`ghp_`, `glpat-`, JWTs, long base64); every `${VAR}` is set.
