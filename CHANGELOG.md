# Changelog

What changed in each RelicDig release. Until 1.0, a minor version can change the config file, commands or reports; this page says what to update.

## [Unreleased]

The rest of the v1 build plan.

### Added

- **Dev servers (proxy mode).** `frontend.mode: proxy` starts your dev or preview server and fronts it: counters go into the bundler's output and count for your `.ts`/`.tsx`/`.jsx` lines through its source maps, index maps (Turbopack) and the modules inside webpack's `eval` strings included; Content-Security-Policy, gzip/br and HMR WebSockets are handled. Tested end to end with Vite, webpack-dev-server and Next.js. With webpack's default `eval` devtool, which writes no source maps, modules are matched to your files by block names, with a `no_sourcemap` warning per file. Examples: [`examples/shop-vite`](https://github.com/testrelic-ai/relicdig/tree/main/examples/shop-vite) (Vite, React and TypeScript, and the same frontend under webpack-dev-server) and [`examples/shop-next`](https://github.com/testrelic-ai/relicdig/tree/main/examples/shop-next). See [decision 0011](https://github.com/testrelic-ai/relicdig/blob/main/docs/decisions/0011-proxy-mode.md) and [decision 0017](https://github.com/testrelic-ai/relicdig/blob/main/docs/decisions/0017-index-maps-and-eval-modules.md).
- **Next.js 16**: under `next dev` (Turbopack or `--webpack`) and `next start`, RelicDig measures per test the browser code and the server code (Server Components, route handlers, server actions). `frontend.proxy.backend` makes a backend the dev server; for a Next.js app (`frontend.framework`), files go to the frontend or the backend by their `'use client'` and `'use server'` lines and Next.js's file names, and a module both use is counted in each (so is a Server Component that is not one of Next.js's special files, whose frontend copy never runs); `backend[].process` picks the Node process to measure for other launchers; `frontend.docker.path_map` maps a containerised dev server's paths. `next start` needs `productionBrowserSourceMaps: true`, and the minifier removes some frontend blocks; `next build --webpack` needs `experimental.serverSourceMaps: true` for server code. Example: [`examples/shop-next`](https://github.com/testrelic-ai/relicdig/tree/main/examples/shop-next). See [Next.js](https://github.com/testrelic-ai/relicdig/blob/main/docs/configuration.md#nextjs), [decision 0018](https://github.com/testrelic-ai/relicdig/blob/main/docs/decisions/0018-bundled-node-servers-and-nextjs.md) and the [known limits](https://github.com/testrelic-ai/relicdig/blob/main/docs/status.md#known-limits-of-this-build).
- **New run warnings**: `frontend_not_instrumented` (with the reasons and the fix), `frontend_no_scripts` and `frontend_no_hits` when proxy mode could count nothing in the browser, `dev_server_errors` for requests to the dev server that failed, `backend_not_measured` for a Node backend none of whose scripts could be tied to its files, and `source_edited`. They are in `results.json` and `summary.md`, printed under the summary line and shown on the HTML report's overview. See [warnings](https://github.com/testrelic-ai/relicdig/blob/main/docs/commands.md#warnings).
- **`relicdig serve`**: one stack with no tests; everything you do in the browser until Enter or Ctrl+C is recorded as one session, with its own report. `--yes` skips the approval of commands from Git sources, as in `run`.
- **Python backends** (`runtime: python`): coverage.py (7.4 or later, in the app's environment) inside the app through an MIT agent, per test; the backend runs as one process, with no reloader. Example: [`examples/shop-python`](https://github.com/testrelic-ai/relicdig/tree/main/examples/shop-python) (FastAPI). See [decision 0012](https://github.com/testrelic-ai/relicdig/blob/main/docs/decisions/0012-python-backends.md).
- **Git sources** on GitHub (and Enterprise Server), GitLab (and self-managed), Bitbucket Cloud and Azure DevOps: `auth login|status|logout`, `repos list`, `sources sync`, `cache clean`, `init --from-git`, `run --ref`. Tokens stay in the OS keychain and out of logs, argv and `.git/config`, and a repository's commands run only after you approve them once (or with `--yes`). Log in with a token (`auth login --with-token`): the device-flow login needs TestRelic's OAuth apps, which are not registered yet, so until then it needs `--client-id` with an app of your own. Tested against mock servers for all four providers; not yet run against the real services. See [Git providers](https://github.com/testrelic-ai/relicdig/blob/main/docs/providers.md).
- **Parallel stacks** (`--workers N`), **fixture mode** (`--mode fixture` with the new MIT [`@relicdig/playwright`](https://github.com/testrelic-ai/relicdig/tree/main/agents/playwright) package: one Playwright process per stack; not on npm yet, so install it from a clone as its README says) and **`--repeat N`** (flags blocks that differ between runs). See [decision 0015](https://github.com/testrelic-ai/relicdig/blob/main/docs/decisions/0015-parallel-stacks-and-fixture-mode.md).
- **Docker Compose stacks**: backends and frontends in your own Compose services, one project per worker, with path mapping and an image check. Needs Compose v2; Playwright in a container and .NET backends in Docker are not supported yet. See [decision 0014](https://github.com/testrelic-ai/relicdig/blob/main/docs/decisions/0014-docker-stacks.md).
- **`relicdig impact`**: the tests a change needs, as a Playwright `--grep` pattern, a `file:line` list or JSON, plus the report's Impact view. A change it cannot tie to blocks selects every test and says why.
- **`relicdig publish`**: one summary comment per pull or merge request on GitHub, GitLab, Bitbucket and Azure DevOps, edited in place on later runs, with the changed code the tests ran and missed. Checked live on GitHub; GitLab, Bitbucket and Azure DevOps only against mock servers so far. See the [CI guide](https://github.com/testrelic-ai/relicdig/blob/main/docs/ci.md).
- **`relicdig doctor`**: checks tools, browsers, ports, credentials, Docker and the settings that break per-test coverage (for Next.js: a `distDir` per worker, `productionBrowserSourceMaps`, `experimental.serverSourceMaps`, also behind npm, pnpm, yarn and bun scripts), with a fix for each problem; `--start` starts the stack once, after the same one-time approval as a run when a backend or the dev server comes from a Git source (`--yes` for CI).
- `run --gateway-host` for a browser in a container (with a warning), and a [security page](https://github.com/testrelic-ai/relicdig/blob/main/docs/security.md) with the review of every default.

### Changed

- `results.json` gains optional `repeats`, `repeat_statuses`, `nondeterministic`, `run.telemetry.overhead_ms`/`workers_stopped` and `scope` on a file record.
- **New IDs for a file in two tiers.** A backend whose root overlaps the frontend's (or an earlier backend's) now reports the shared files with their own file and block IDs, and their records get `scope: "backend:<name>"`. Before, both tiers used the same IDs and their coverage of such a file ended up in one record. Tools that compare `results.json` across runs see new IDs for those records. See [decision 0018](https://github.com/testrelic-ai/relicdig/blob/main/docs/decisions/0018-bundled-node-servers-and-nextjs.md).
- The scanner records `'use client'`, `'use server'` and `import 'server-only'`, and its version went to 3, so the first scan after the update rebuilds the scan cache. Block IDs do not change.
- A file edited while the stack runs (`relicdig serve`) is counted by block name when the dev server's copy equals the file on disk, with a `source_edited` warning; before, it was not counted (`source_mismatch`).
- Every run warning is now printed under the summary line (one line per code for the warnings about files) and shown on the HTML report's overview; before, they were only in `results.json` and `summary.md`.
- Source maps are read by a new crate, `rd-srcmap`, shared by the gateway, the Node collector and the correlator.
- The scan cache is 16 shard files per scanned root instead of one file per source file. A cold scan of 10,000 files (120,000 blocks) dropped from 5.9–12.5 s to 1.1 s in the budget test (release build, 4 threads); a warm scan takes 0.43 s.

### Fixed

- Node backends started with a `start:` command now work on Windows: the bootloader's path in `NODE_OPTIONS` was mangled there. A `NODE_OPTIONS` from the backend's `env` (such as `--import tsx`) is kept. `examples/shop-vite`'s TypeScript backend is started this way (`start: npx tsx backend/src/server.ts`), and CI runs it on Linux, macOS and Windows.
- Local backends' inspector and Python agent always listen on 127.0.0.1, whatever `RELICDIG_INSPECT_HOST` or `RELICDIG_AGENT_HOST` say in your environment.
- Browser block hits from a test's last action could be lost when the test ended at once (the browser closed before the hits were sent); the prelude now sends them synchronously.
- The gateway sometimes answered 502 when a dev server had just closed an idle connection, and a page then failed to load. Idle connections are now closed after 4 s, and a GET, HEAD or OPTIONS that fails on a dropped connection is sent once more; what still fails is reported in a `dev_server_errors` warning.
- Pages of a Next.js 16 dev server did not hydrate through the gateway unless next.config listed `127.0.0.1` in `allowedDevOrigins`: Next.js refuses its dev scripts and HMR socket to an Origin other than `localhost`, and the gateway is `127.0.0.1`. The gateway now sends `Origin: localhost` on those requests when they come from its own pages; pages of other sites keep their Origin (see [Security](https://github.com/testrelic-ai/relicdig/blob/main/docs/security.md#things-to-know)).
- On Linux and macOS, a config named with `..` (`relicdig -c ../app/relicdig.yaml`) and no `sources:` section kept the `..` in the path of its folder, so backend files did not match the paths the Node and Python collectors report, and their blocks counted as not run. The path is now resolved when the config loads.
- A malformed source map can no longer make RelicDig panic (a `%` before a multi-byte character in a `data:` URL, numbers too large for their type).

## [0.3.0] - 2026-12-14

### Added

- C# and .NET backends: with `runtime: dotnet` and `entry: path/to/App.csproj`, RelicDig builds the app with a probe at the start of every method, lambda and branch and measures it per test. The build goes into `.relicdig/`; your files and your `bin/` and `obj/` stay untouched. Needs the .NET SDK 8 or later. See [decision 0010](https://github.com/testrelic-ai/relicdig/blob/main/docs/decisions/0010-csharp-dotnet.md).
- C# tests: `runner: dotnet` runs Playwright for .NET tests (NUnit, MSTest or xUnit) one at a time with `dotnet test`.
- `scan` reads C# files, `init` recognises .NET web projects and C# test projects, and `suggest` drafts C# tests when the suite is C#.
- [`examples/shop-dotnet`](https://github.com/testrelic-ai/relicdig/tree/main/examples/shop-dotnet): the shop example with an ASP.NET Core backend and C# tests.
- [SECURITY.md](https://github.com/testrelic-ai/relicdig/blob/main/SECURITY.md): how to report a vulnerability.

### Changed

- The scan skips `bin/`, `obj/` and generated C# files (`*.g.cs`, `*.g.i.cs`, `*.Designer.cs`) by default.
- The report header shows only the logo.

### Fixed

- The report's "run this test alone" command now escapes `\`, `$` and backticks as well as `"`, so a test title containing them pastes as a working command.

## [0.2.0] - 2026-12-14

### Changed

- RelicStratum is now RelicDig: the command is `relicdig`, and the installers also add the short alias `trdig`. The config file is `relicdig.yaml`, the run folder `.relicdig/` and the environment variables `RELICDIG_*`. The old names are not read, so rename them in existing setups. See [decision 0009](https://github.com/testrelic-ai/relicdig/blob/main/docs/decisions/0009-rename-to-relicdig.md).
- The install links are https://is.gd/relicdig (macOS and Linux) and https://is.gd/relicdig_ps (Windows).

## [0.1.0] - 2026-12-14

First release, as RelicStratum: per-test coverage for Playwright tests in JavaScript or TypeScript over Node.js backends and the frontend, an HTML report, LCOV and Cobertura output, AI-suggested tests for the code no test reached, and one-line installers for macOS, Linux and Windows.

[Unreleased]: https://github.com/testrelic-ai/relicdig/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/testrelic-ai/relicdig/releases/tag/v0.3.0
[0.2.0]: https://github.com/testrelic-ai/relicdig/releases/tag/v0.2.0
[0.1.0]: https://github.com/testrelic-ai/relicdig/releases/tag/v0.1.0
