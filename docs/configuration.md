# Configuration

One config file describes where the three codebases are (frontend source, backend source, end-to-end tests) and how to start them. It can be YAML, JSON or plain text; all three load into the same typed model. RelicStratum looks for `relicstratum.yaml`, `.yml`, `.json` or `.txt` in the current folder, or takes `-c PATH`.

Precedence: command-line flags, then `RELICSTRATUM_*` environment variables, then the file, then defaults.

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
  mode: proxy                    # serve | proxy (proxy arrives in M4)
  proxy:
    start: npm run dev -- --port ${PORT}
    upstream: http://127.0.0.1:${PORT}
    ready: /
  sourcemaps: true

backend:
  - name: api
    source: api
    root: src
    runtime: python              # node | python (python arrives in M5)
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
report: { out: .relicstratum, formats: [html, json, lcov, cobertura, markdown] }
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
| `frontend.proxy.start` / `.upstream` / `.ready` | command / URL / path | | Dev server start command, its URL, health path |
| `frontend.sourcemaps` | bool | true | Map generated JS back to `root` |
| `backend` | object or list | | One entry per backend process |
| `backend[].name` | string | `backend` | Used in logs and reports |
| `backend[].runtime` | `node` \| `python` | required | |
| `backend[].entry` | path | | Node only: started as `node --inspect-brk=... <entry>` (relative to the source). A TypeScript entry works with a loader, e.g. `env: { NODE_OPTIONS: "--import tsx" }`: coverage maps back to the `.ts` files through the loader's inline source maps |
| `backend[].ready_timeout_s` | int | 30 | Longest wait for the backend's inspector and port (raise it for servers that migrate a database at start-up) |
| `backend[].start` | command | | Any start command; Node uses the bootloader |
| `backend[].port` | int | allocated | Exposed as `${PORT}` |
| `backend[].routes` | list | `[/api]` | Path prefixes forwarded to this backend, matched on whole segments (`/api` never matches `/api.js`) |
| `backend[].env` | map | | Extra env vars; `${RS_WORKER}` is the worker index |
| `e2e.runner` / `.command` / `.install` | enum / command / command | `playwright` / `npx playwright test` / none | |
| `e2e.project` | string | first project | Playwright project to run |
| `e2e.base_url_env` | string | `E2E_BASE_URL` | Env var the suite reads its base URL from |
| `run.workers` / `.mode` / `.settle_ms` / `.max_settle_ms` / `.test_timeout_s` | | 1 / spawn / 300 / 5000 / 120 | |
| `include` / `exclude` | globs | | Applied to the frontend and backend roots |
| `report.out` / `.formats` | path / list | `.relicstratum` / all | |
| `thresholds.frontend_blocks` / `.backend_blocks` | percent | none | Used with `--fail-on threshold` |
| `ai.provider` | `testrelic` \| `anthropic` \| `openai` \| `ollama` \| `openrouter` \| `openai-compatible` | none | The model `relicstratum suggest` asks for missing tests ([below](#ai-suggested-tests)) |
| `ai.model` | string | per provider | `ostra-pro` for `testrelic`, `claude-opus-5-5` for `anthropic`; required for the rest |
| `ai.api_key_env` | env var name | per provider | Variable the key is read from; never the key itself |
| `ai.base_url` | URL | per provider | API root; required for `openai-compatible` |
| `ai.send` | `snippets` \| `outline` | `snippets` | `outline` sends block names and line ranges only, no code |
| `ai.max_suggestions` / `ai.timeout` | int / duration | 10 / `120s` | Most suggestions kept; longest wait for the model to answer or send the next part |

Defaults always exclude `node_modules`, `dist`, `build`, `.next`, `coverage`, `*.min.js`, `*.d.ts`, test files (`*.spec.*`, `*.test.*`, `__tests__`), `.gitignore`d files and the e2e root.

## AI-suggested tests

An `ai` block lets `relicstratum suggest` (or `relicstratum run --suggest`) ask a model you choose which end-to-end tests are missing. The block alone sends nothing: only those two commands call a model.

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

What is sent: each gap (a block no test reached) with a few lines of context, numbered `g1`, `g2`, …; the run's test files; and the backend routes the run saw. Never sent: environment variables, `.env` files, files outside the configured sources, other runs. The exact prompt is saved as `suggestions/prompt.md` in the run folder and shown in the report; `relicstratum suggest --dry-run` writes it without sending anything.

What comes back is checked before anyone sees it: it must match `schema/suggestions.v1.json`, and a suggestion that points at a gap the run doesn't have is dropped (and listed). RelicStratum counts each suggestion's gain from the gap ids itself. The drafts are never run or written into your test folder. A failure (missing key, network, provider error) never changes a run's exit code. Requests go out over plain HTTPS from the single `relicstratum` binary: no SDK, no Node or Python.

Claude requests use the Messages API with adaptive thinking, `effort: high`, structured output and server-side refusal fallbacks (`fallbacks: "default"`, beta `server-side-fallback-2026-07-01`) on the models that support them. Ostra requests send `x-ostra-session` (one value per run) and `reasoning_effort: medium`.

## Environment variables in values

`${VAR}` is replaced from the environment; `${VAR:-default}` supplies a default; `$${` writes a literal `${`. An unset variable without a default is an error. `${PORT}` and `${RS_WORKER}` are filled in per stack at run time.

## Validation

Every problem is listed at once, each with file, line and a fix:

```text
relicstratum.yaml has 3 problems:
  relicstratum.yaml:2  frontend.rot: unknown field `rot`
      fix: did you mean `root`?
  relicstratum.yaml:5  backend[0]: Node backends need exactly one of `entry` or `start`
      fix: use `entry: path/to/server.js` (started as `node --inspect-brk`), or `start: <command>`
  relicstratum.yaml:9  backend[0].env.TOKEN: this value looks like a token or secret; secrets never go in the config file
      fix: put it in an environment variable and write `${MY_TOKEN}` here
```

Checks include: every role points at an existing source and root; exactly one of `entry`/`start` per Node backend and `start` for Python; routes don't overlap or use `/__relicstratum/`; proxy mode has `upstream`; serve mode has an index file; no typed-in tokens (`ghp_`, `glpat-`, JWTs, long base64); every `${VAR}` is set.
