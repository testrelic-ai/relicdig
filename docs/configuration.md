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

The machine that runs `relicdig run` needs the .NET SDK (8 or later). RelicDig sets `ASPNETCORE_URLS` to the backend's port unless `env` sets `ASPNETCORE_URLS` or `URLS`. The C# tests read their base URL from `E2E_BASE_URL`, for example in an NUnit `PageTest`:

```csharp
public override BrowserNewContextOptions ContextOptions() => new()
{
    BaseURL = Environment.GetEnvironmentVariable("E2E_BASE_URL"),
};
```

A C# backend can be tested by a JavaScript or TypeScript Playwright suite too, and C# tests can test a Node backend: the backend's `runtime` and the tests' `runner` are independent.

## Full form

Named sources, each a local path or a Git repository on GitHub, GitLab, Bitbucket Cloud or Azure DevOps, plus the roles that point at them. A Git source is fetched into `.relicdig/work/<source>@<sha12>` before anything is scanned or run; logins, CI tokens and self-hosted servers are covered in [Git providers](providers.md).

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
| `sources.<name>.git` | object | | `provider` (github, gitlab, bitbucket, azure), `host` (self-hosted GitHub Enterprise Server or GitLab only), `repo` (`owner/name`; GitLab subgroups `group/sub/name`; Azure `org/project/repo`), `ref` (branch, tag or SHA; default: the default branch; `run --ref SOURCE=REF` overrides it), `path` (monorepo subfolder: the source's folder, checked out sparsely with the roots the roles name), `submodules` (default false) |
| `frontend.source` / `.root` | name / path | config folder / required | Codebase and folder whose code is reported |
| `frontend.mode` | `serve` \| `proxy` | `serve` | Serve static files, or front a dev server |
| `frontend.serve.dir`, `.index` | path, string | `root`, `index.html` | Folder served in serve mode |
| `frontend.proxy.start` / `.upstream` / `.ready` | command / URL / path | — / required / `/` | Dev server start command (optional if it is already running), its plain `http://` URL (`https://` upstreams are refused), and the path polled until it answers 2xx. `${PORT}` in either is a free port per stack |
| `frontend.proxy.ready_timeout_s` | int | 120 | Longest wait for the dev server to answer `ready` |
| `frontend.sourcemaps` | bool | true | Map generated JS back to `root` |
| `frontend.keep_devtools_maps` | bool | false | Proxy mode: keep a rewritten source map on instrumented scripts for the browser's devtools (slower); by default the stale map comment is dropped |
| `backend` | object or list | | One entry per backend process |
| `backend[].name` | string | `backend` (`backend0`, `backend1`, … when there are several) | Used in logs and reports; must be unique |
| `backend[].source` / `.root` | name / path | config folder / required | Codebase and folder whose code is reported; only files under `root` are measured |
| `backend[].runtime` | `node` \| `dotnet` \| `python` | required | Python: see [Python backends](#python-backends) |
| `backend[].entry` | path | | Node: started as `node --inspect-brk=... <entry>` (relative to the source). A TypeScript entry works with a loader, e.g. `env: { NODE_OPTIONS: "--import tsx" }`: coverage maps back to the `.ts` files through the loader's inline source maps. .NET (required): the app's `.csproj`, built with probes into `.relicdig/dotnet/<name>/` and started as `dotnet <app>.dll` from the project's folder |
| `backend[].ready_timeout_s` | int | 30 | Longest wait for the backend's inspector (Node) or agent (Python) and its port (raise it for servers that migrate a database at start-up); kept between 1 and 1800 |
| `backend[].start` | command | | Any start command, run by the shell from the source's folder; Node uses the bootloader. Required for Python ([below](#python-backends)). Not for .NET, which RelicDig builds and starts itself |
| `backend[].port` | int | allocated | Exposed as `${PORT}` and the `PORT` variable. Refused next to `docker`, and with more than one worker |
| `backend[].routes` | list | `[/api]` | Path prefixes forwarded to this backend, matched on whole segments (`/api` never matches `/api.js`); each starts with `/`, none overlaps another or uses `/__relicdig/` |
| `backend[].env` | map | | Extra env vars; `${RD_WORKER}` is the worker index and `${PORT}` the backend's port |
| `backend[].docker` / `frontend.docker` | `{ service, port }` | | Run that role in a Docker Compose service instead of a local process; backends also take `path_map` ([Docker](#docker)) |
| `docker.compose` / `.cli` / `.keep` / `.build` | list / enum / bool / bool | `compose.yaml` or `docker-compose.yml` / `docker` / false / true | Your Compose files, `docker` or `podman`, keep containers after the run, build images first ([Docker](#docker)) |
| `e2e.source` / `.root` | name / path | config folder / required | Codebase and folder of the tests; `install` and the runner run from `root`, which is never scanned as app code |
| `e2e.runner` / `.command` / `.install` | enum / command / command | `playwright` / `npx playwright test` / none | `runner: dotnet` runs C# tests with `dotnet test`, one at a time, and takes no `command`. `install` runs once before the stack starts (not in `serve`) |
| `e2e.project` | string | first project | Playwright project to run. With `runner: dotnet`, the test project's `.csproj` (relative to `root`); by default the only one in `root` |
| `e2e.base_url_env` | string | `E2E_BASE_URL` | Env var the suite reads its base URL from |
| `e2e.docker` | `{ service }` | | Accepted in the file, but `relicdig run` refuses it: Playwright in a container is not supported yet ([Docker](#docker)) |
| `run.workers` / `.mode` / `.settle_ms` / `.max_settle_ms` / `.test_timeout_s` | int / enum / ms / ms / s | 1 / spawn / 300 / 5000 / 120 | Stacks side by side ([parallel stacks](#parallel-stacks-fixture-mode-and-repeats)); `spawn` (one runner process per test, zero changes) or `fixture` (one per stack, needs `@relicdig/playwright` and `runner: playwright`); settle timing (`settle_ms` no larger than `max_settle_ms`); per-test timeout. `workers` and `test_timeout_s` are at least 1 |
| `include` / `exclude` | globs | | Applied to the frontend and backend roots |
| `report.out` / `.formats` | path / list | `.relicdig` / all | Output folder, relative to the config file (`--run-dir` overrides it); formats from `html`, `json`, `lcov`, `cobertura`, `markdown` |
| `thresholds.frontend_blocks` / `.backend_blocks` | percent | none | From 0 to 100. Used with `--fail-on threshold`; `--min-frontend-blocks` and `--min-backend-blocks` override them |
| `ai.provider` | `testrelic` \| `anthropic` \| `openai` \| `ollama` \| `openrouter` \| `openai-compatible` | none | The model `relicdig suggest` asks for missing tests ([below](#ai-suggested-tests)) |
| `ai.model` | string | per provider | `ostra-pro` for `testrelic`, `claude-opus-5-5` for `anthropic`; required for the rest |
| `ai.api_key_env` | env var name | per provider | Variable the key is read from; never the key itself |
| `ai.base_url` | URL | per provider | API root; required for `openai-compatible` |
| `ai.send` | `snippets` \| `outline` | `snippets` | `outline` sends block names and line ranges only, no code |
| `ai.max_suggestions` / `ai.timeout` | int / duration | 10 / `120s` | Most suggestions kept (1 to 50); longest wait for the model to answer or send the next part (1 s to 1 h, written as `120`, `120s`, `2m` or `1m30s`) |

Defaults always exclude `node_modules`, `dist`, `build`, `.next`, `coverage`, `*.min.js`, `*.d.ts`, test files (`*.spec.*`, `*.test.*`, `__tests__`), C# in `bin/` and `obj/`, generated C# (`*.Designer.cs`, `*.g.cs`), `.gitignore`d files and the e2e root.

## Proxy mode (dev servers)

With `mode: proxy` the gateway fronts your dev or preview server (tested with Vite; for webpack and Next.js see **Source maps** below) instead of serving files. The browser still talks only to the gateway: it forwards every request, adds the prelude to HTML pages, and puts counters into the JavaScript the dev server returns. Each counter counts for the block in your source file that the script's source map points at, so the report shows your `.tsx`/`.ts`/`.jsx` lines, not bundler output.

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
- **Source maps.** Plain source maps, inline or in a `sourceMappingURL` file, are read; the dev server must produce them. Vite does. webpack does with `devtool: 'source-map'`; with `cheap-module-source-map`, which maps lines but not columns, a callback that starts in the middle of a line counts for the function around it. Not read yet: webpack's `eval` devtools (webpack's development default, and what `next dev --webpack` always uses) and index maps with `sections` (what Turbopack, the default bundler of Next.js 16, serves). Those scripts pass through without counters and, for now, without a warning, so Next.js records 0 frontend blocks. A script with no usable map whose URL is one of your files (as with Vite) is matched to it by block names, with a `no_sourcemap` warning.
- **HMR** works through the gateway: WebSocket upgrades pass straight through. A file you edit during a run is not counted until it matches the file RelicDig scanned again (`source_mismatch` warning).
- **Content-Security-Policy** headers and `<meta>` tags get the prelude's hash and `connect-src 'self'` when they need them.
- **Compression** is handled: RelicDig asks for uncompressed responses and decodes gzip, deflate and br when a server compresses anyway.
- **Service workers** can serve cached, uninstrumented scripts. Set Playwright's `serviceWorkers: 'block'`.
- **Inline `<script>` blocks** in HTML are not instrumented; code in modules is.

`relicdig serve` starts the same stack with no tests: use the app in a browser through the gateway and press Enter to write a report of everything you did. [`examples/shop-vite`](https://github.com/testrelic-ai/relicdig/tree/main/examples/shop-vite) is a Vite + React + TypeScript frontend with a TypeScript backend run by `tsx`; see [decision 0011](decisions/0011-proxy-mode.md).

## Parallel stacks, fixture mode and repeats

**`--workers N`** (or `run.workers`) starts N independent stacks side by side, each with its own gateway, backends, dev server and ports, and runs tests on all of them. Each stack still runs one test at a time, so every test's coverage is exactly the code it caused. Tests are dealt longest first, from the durations of the previous run in `.relicdig/history.json` (tests with no history first, alphabetically).

- Shared state is yours to split: `${RD_WORKER}` (0, 1, …) is set in every backend's `env` and the dev server's environment, for example `env: { DATABASE_URL: "postgres://localhost/shop_${RD_WORKER}" }`.
- A fixed `backend[].port` cannot be shared, so it is refused with more than one worker; use `${PORT}`. For the same reason `frontend.proxy.start` must contain `${PORT}` (and `upstream` with it): each worker starts its own dev server.
- Dev servers that keep caches in the project need one per worker. Vite: add `--bypass-lock` to the start command and ``cacheDir: process.env.RD_WORKER ? `node_modules/.vite-w${process.env.RD_WORKER}` : undefined`` to `vite.config` (as [`examples/shop-vite`](https://github.com/testrelic-ai/relicdig/tree/main/examples/shop-vite) does).
- A backend or dev server that crashes is restarted once. If it crashes a second time, that worker stops: in spawn mode the other workers take its remaining tests (with no worker left, they are reported as `infra_error`); in fixture mode, where tests are dealt to stacks in advance, its remaining tests are reported as `infra_error` (not run).

**Fixture mode** (`--mode fixture` or `run.mode: fixture`) runs each stack's tests in one Playwright process instead of one per test, which saves Playwright's start-up (about 1.5–2.5 s) on every test. It needs one change to the suite: import `test` (and `expect`) from the MIT [`@relicdig/playwright`](https://github.com/testrelic-ai/relicdig/tree/main/agents/playwright) package instead of `@playwright/test`. Before and after each test its fixture waits while RelicDig resets and reads the backends, through the gateway. Outside fixture mode the fixture does nothing. [`examples/shop-node`](https://github.com/testrelic-ai/relicdig/tree/main/examples/shop-node) has the same suite in `tests-fixture/` and `relicdig.fixture.yaml`.

```js
const { test, expect } = require('@relicdig/playwright');
```

The package is not on npm yet. Until it is, install it from a clone of RelicDig: `npm install --install-links --save-dev path/to/relicdig/agents/playwright` (`--install-links` copies it, so it finds your `@playwright/test`).

**`--repeat N`** runs every test N times. `results.json` keeps one result per test: its coverage is the union of the runs, its status the first failure if any (`repeat_statuses` has each run's), and `nondeterministic` lists the blocks that some runs hit and others did not (runs that ended in `infra_error` are left out of that comparison). The terminal says how many blocks differed. In fixture mode the repeats run through Playwright's `--repeat-each`.

`results.json` records each test's `worker`, and `run.telemetry.overhead_ms` RelicDig's own time per test (reset, read, correlate, write; with Playwright's start-up in spawn mode).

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

- **coverage.py 7.4 or later** must be installed in the Python environment the start command uses (`pip install "coverage>=7.4"`). Without it the backend stops at start-up with one line that names that Python and the `pip` command to run, and `relicdig run` exits with code 3.
- **The start command** runs through the shell from the source's folder, with `${PORT}` filled in. The server must listen on `127.0.0.1:${PORT}`. RelicDig puts its MIT agent in front of any `PYTHONPATH` you set, so don't start Python with `-I` or `-E`, which ignore `PYTHONPATH`. Unless you set `PYTHONUNBUFFERED`, it is set to `1`, so a crash's last log lines are not lost in a buffer.
- **One process.** RelicDig measures the process that imports code from `root`. Run one worker and no reloader: `uvicorn --workers 1` without `--reload`, `gunicorn -w 1`, `flask run --no-reload`, `manage.py runserver --noreload`. A second worker is not measured, and the requests it serves are lost from the report.
- **Concurrency.** Threads and asyncio need nothing. gevent and eventlet apps set `RELICDIG_COVERAGE_CONCURRENCY` in the backend's `env` (comma-separated); it becomes coverage.py's `concurrency` option.
- **Lines** come from coverage.py: a line that ran is hit, a statement that didn't run is missed, and module-level code (imports, class bodies, decorators, route registration) is neutral. A `def` line is hit when its function ran. A lambda that shares its line with other code counts as run when that line ran, because line coverage can't tell the two apart.
- Your own coverage settings (`.coveragerc`, `setup.cfg`, `pyproject.toml`) are not read.

## Docker

A Node or Python backend, and the frontend's dev server, can run in a Docker Compose service instead of a local process; coverage works the same ([decision 0014](decisions/0014-docker-stacks.md)). Your images and Compose files need no changes.

```yaml
docker:
  compose: [docker-compose.yml, docker-compose.test.yml]   # your files, merged in order
  cli: docker                    # or podman (runs `podman compose`)
  keep: false                    # leave the containers running after the run
  build: true                    # build the images before starting

frontend:
  root: src
  mode: proxy
  docker: { service: web, port: 5173 }     # the gateway fronts this service

backend:
  - name: api
    root: src
    runtime: node
    routes: [/api]
    docker:
      service: api               # the Compose service
      port: 4000                 # the port the app listens on inside the container
      path_map: { /app: . }      # container folder: repo folder; detected when left out
```

| Field | Default | Meaning |
| --- | --- | --- |
| `docker.compose` | `compose.yaml` (else `compose.yml`, `docker-compose.yaml`, `docker-compose.yml`) with its `.override` file | Your Compose files, relative to the config file, merged in order before RelicDig's override |
| `docker.cli` | `docker` | `podman` runs `podman compose` |
| `docker.keep` | false | Leave each worker's containers running after the run and print the command that removes them |
| `docker.build` | true | Run `docker compose build` before starting |
| `<role>.docker.service` | required | The Compose service that runs this role |
| `<role>.docker.port` | required | The port the app listens on inside the container |
| `backend[].docker.path_map` | detected | Container folder to repo folder (relative to the backend's source folder); the longest matching prefix wins |

A role has either `docker` or `entry`/`start` (`proxy.start`/`proxy.upstream` for the frontend), never both. A frontend in Docker runs in proxy mode; `proxy.ready` still names the path polled.

**One Compose project per worker.** RelicDig writes `runs/<id>/compose.w<N>.override.yml` and runs `docker compose -p rd-<run>-w<N> -f <your files> -f <override> up -d --wait`. The project name keeps each worker's containers, networks and volumes apart. At the end, `docker compose -p rd-<run>-w<N> down -v --remove-orphans` removes that project only. The override:

- publishes the app's port and the collector's port (the Node inspector on 9229, the Python agent on 9339) as `127.0.0.1::<port>`: a random host port, on the loopback interface only;
- replaces the ports your files publish for the role's service, removes those of other services and drops a fixed `container_name`, so workers never collide (this uses Compose's `!override` and `!reset` tags, which need Docker Compose 2.24.4 or later; without them 2.17 is enough);
- mounts RelicDig's agents read-only at `/relicdig` and sets the agents' environment: for Node `NODE_OPTIONS=--require /relicdig/node/boot.cjs` (added to a `NODE_OPTIONS` your files or the backend's `env` set) and the inspector on `0.0.0.0:9229`; for Python `/relicdig/python` first on `PYTHONPATH`, the agent on `0.0.0.0:9339` and a random token, which is passed to Compose as a variable and never written to the file;
- sets `RD_WORKER`, `PORT` (unless your files set it) and the backend's `env`. `${RD_WORKER}` works in your Compose files too.

Services that no role names, such as `postgres` or `redis`, start as dependencies: each worker gets its own copy. RelicDig waits for Compose's healthchecks (`--wait`), attaches the collectors through the published ports, and waits until the app answers HTTP. Every service's log goes to `runs/<id>/logs/` (`backend-<name>-w<N>.log`, `frontend-w<N>.log`, `docker-<service>-w<N>.log`, plus `docker-up-w<N>.log`, `docker-down-w<N>.log` and `docker-build.log`). Images that your files build without naming them are tagged `rd-<project>-<hash>-<service>` and reused by later runs.

- **Listen on 0.0.0.0** inside the container (not `127.0.0.1`), or Docker cannot forward the app's port.
- **Where the code lives.** V8 and coverage.py report paths inside the container (`/app/src/routes.js`). `path_map` rewrites the longest matching container folder to a repo folder before correlation. Without it, RelicDig reads the service's bind mounts, then its `working_dir` or the image's `WORKDIR`, which it maps to the build context (or to the backend's source folder for an image it does not build).
- **The image must hold the code being reported.** Before the tests, RelicDig compares the SHA-256 of every scanned backend file inside the container (`sha256sum`, or a Node or Python one-liner in images without it) with the repo. A file that differs or is missing stops the run with exit code 3 and names the files: otherwise an image built from another commit would be reported as code that didn't run. Rebuild (`docker.build: true`), bind-mount the code, or fix `path_map`.
- **Python images need coverage.py 7.4 or later.** Without it the agent stops the app with one line naming the `pip` command, and the run exits with code 3. Node images need nothing; a `NODE_OPTIONS` set only in a Dockerfile is replaced, so repeat it in the backend's `env`.
- **One process per container**, as for local backends; `network_mode: host` and several replicas are refused. A crashed container is restarted (`docker compose restart`) and the collector attaches again, as for a local backend.
- **Order of backends.** The collectors attach in the order of `backend`. A backend whose container waits for another backend's healthcheck (`depends_on: { condition: service_healthy }`) must come after it.
- **A local engine.** RelicDig connects to ports published on this machine's `127.0.0.1`, so remote engines (`DOCKER_HOST=ssh://…`, `tcp://` to another host) are refused. Docker Desktop, Docker Engine and Podman machines work.
- **Safety.** RelicDig never runs containers privileged, never mounts the Docker socket into them and never edits your Compose files. Images with a read-only root file system work: the agents only read from `/relicdig`.
- **Playwright runs on this machine** and reaches the containers through their loopback ports. Playwright in a container (`e2e.docker`) and .NET backends in Docker are not supported yet: `relicdig run` refuses them before anything starts, with exit code 2.
- **One service per role.** Two roles that name the same Compose service are refused.

[`examples/shop-node`](https://github.com/testrelic-ai/relicdig/tree/main/examples/shop-node) and [`examples/shop-python`](https://github.com/testrelic-ai/relicdig/tree/main/examples/shop-python) each have a `compose.yaml` (the backend plus a Postgres dependency) and a `relicdig.docker.yaml`: `relicdig -c relicdig.docker.yaml run`.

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

`${VAR}` is replaced from the environment; `${VAR:-default}` supplies a default; `$${` writes a literal `${`. An unset variable without a default is an error; an empty one counts as unset. `${PORT}` and `${RD_WORKER}` are filled in per stack at run time.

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

Checks include: `version` is 1; there is an `e2e` section and a `frontend` or `backend`; every role points at an existing source and root; a source has `path` or `git`, not both, and a `repo` of the right shape; exactly one of `entry`/`start` per Node backend, `start` for Python, an `entry` `.csproj` and no `start` for .NET, or `docker` instead; runtimes other than `node`, `python` and `dotnet`, and runners other than `playwright` and `dotnet`, are refused; backend names are unique; routes start with `/`, don't overlap and don't use `/__relicdig/`; proxy mode has `upstream` (or `docker`); serve mode has an index file; a frontend in Docker uses proxy mode; `port` and `docker` are never set together; `path_map` keys are absolute container paths; values in `run`, `thresholds` and `ai` are in range and well formed (an `api_key_env` that looks like a key is refused); no typed-in tokens (`ghp_`, `glpat-`, JWTs, long base64); every `${VAR}` is set. At run time, the Compose files must exist and name every service the config uses, fixture mode needs `runner: playwright`, and with more than one worker a backend has no fixed `port` and `proxy.start` contains `${PORT}`.
