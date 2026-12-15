# Contributing

Thanks for helping. A few rules keep the project consistent and its licensing clean.

## Developer Certificate of Origin

Every commit needs a `Signed-off-by:` trailer certifying the [Developer Certificate of Origin](https://developercertificate.org/). Use `git commit -s`. A CI check rejects pull requests with unsigned-off commits.

## Licensing

- Rust code and everything else is GPL-3.0-or-later. Every Rust file starts with:

  ```rust
  // SPDX-License-Identifier: GPL-3.0-or-later
  // Copyright (C) 2026 TestRelic AI and RelicDig contributors
  ```

- Code under `agents/` and `assets/report/` runs inside users' apps and reports, and is MIT. Those files start with `SPDX-License-Identifier: MIT`.
- New dependencies must pass `cargo deny check` (MIT, Apache-2.0, BSD-2/3-Clause, ISC, Zlib, Unicode-3.0, MPL-2.0 only).

## Before you open a pull request

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
cargo deny check
```

Snapshot tests use `insta`; review `.snap.new` files with `cargo insta review` (or rerun with `INSTA_UPDATE=always` and read the diff).

Record any decision the build spec leaves open in `docs/decisions/NNNN-title.md` (context, decision, consequences).

### End-to-end tests

The end-to-end tests run the example apps under `examples/`, most of them against a hand-checked golden file in `tests/golden/`. They skip themselves unless their variable is set, and they need the examples' own tools, installed as CI installs them (`.github/workflows/ci.yml`). Run them one at a time (`--test-threads=1`), as CI does. Golden files change only on purpose: regenerate them with `RELICDIG_BLESS=1` and review every changed line by hand.

shop-node (spawn mode, fixture mode, four workers, `--repeat`) and shop-vite (a Vite dev server in proxy mode, a TypeScript backend under tsx, hot reload through the gateway, and the same frontend under webpack-dev-server with the default `eval` devtool) need Node.js (CI uses 22; the webpack variant needs 22.18 or later on 22, or 24.11 or later) and Playwright's Chromium:

```sh
(cd examples/shop-node/tests && npm ci && npx playwright install chromium)
(cd examples/shop-node/tests-fixture && npm ci)      # @relicdig/playwright from agents/playwright
(cd examples/shop-vite && npm ci && cd tests && npm ci)
RELICDIG_E2E=1 cargo test -p relicdig --test examples -- --test-threads=1
```

shop-next (Next.js 16 under `next dev` with Turbopack and with webpack, two workers, `next start`, a build without browser maps, and hot reload through the gateway) needs Node.js 20.9 or later (CI uses 22) and Playwright's Chromium. The tests run `next build` themselves before the `next start` runs; each RelicDig run of the example takes about a minute.

```sh
(cd examples/shop-next && npm ci && cd tests && npm ci && npx playwright install chromium)
RELICDIG_E2E_NEXT=1 cargo test -p relicdig --test examples shop_next -- --test-threads=1
```

The runs must leave the example as it was checked out; CI fails the job when `git status` shows a change. `next.config.ts` turns off the `AGENTS.md` that `next dev` would write, and `tsconfig.json` already lists the build folders of one and two workers (`.next-w0`, `.next-w1`): with three workers or more, Next.js would add lines to it.

shop-python (FastAPI under uvicorn) needs Python with the example's requirements, which include coverage.py (CI uses Python 3.12):

```sh
python -m pip install -r examples/shop-python/requirements.txt
(cd examples/shop-python/tests && npm ci && npx playwright install chromium)
RELICDIG_E2E_PYTHON=1 cargo test -p rd-collect --test python_agent -- --test-threads=1
RELICDIG_E2E_PYTHON=1 cargo test -p relicdig --test examples shop_python -- --test-threads=1
```

shop-dotnet (ASP.NET Core and Playwright for .NET tests) needs the .NET SDK 10, which the example targets, and PowerShell (`pwsh`) for Playwright's browser install:

```sh
(cd examples/shop-dotnet/tests && dotnet build && pwsh bin/Debug/net10.0/playwright.ps1 install chromium)
RELICDIG_E2E_DOTNET=1 cargo test -p rd-collect --test dotnet_build
RELICDIG_E2E_DOTNET=1 cargo test -p relicdig --test examples shop_dotnet -- --test-threads=1
```

The Docker Compose stacks (shop-node and shop-python with their backends in containers, and shop-next's `next dev` in a container) need Docker with Compose v2, the shop-node, shop-python and shop-next suites installed as above (shop-next's container runs the `node_modules` installed on the host, so the host must be Linux x64 with glibc), and coverage.py 7.4 or later on the host for the attach tests. CI runs them on Linux only:

```sh
RELICDIG_E2E_DOCKER=1 cargo test -p rd-collect --test docker_attach -- --test-threads=1
RELICDIG_E2E_DOCKER=1 cargo test -p relicdig --test docker -- --test-threads=1
```

To check an HTML report by hand the way CI does (every view in both themes, no console errors, no network requests): `PLAYWRIGHT_MODULE=$PWD/examples/shop-node/tests/node_modules/@playwright/test node tests/report/check.cjs <run folder>/report/index.html`.

## Documentation and the wiki

The documentation lives in `docs/`. The [wiki](https://github.com/testrelic-ai/relicdig/wiki) is generated from it by `.github/workflows/wiki.yml` on every merge to `main` that changes `docs/`, so edit `docs/`, not the wiki: changes made in the wiki are replaced on the next merge. Link between docs with relative paths (`configuration.md#ai-suggested-tests`, `decisions/0010-csharp-dotnet.md`); the generator turns them into wiki links. Check the links before you open a pull request (CI runs the same check):

```sh
node .github/scripts/docs-to-wiki.cjs --check
```

A new page in `docs/` shows up in the wiki's Home and sidebar by itself; a new main guide (not a decision) also gets a line in the `MAIN` list at the top of the script.

## Releasing (maintainers)

Release CI runs only for a pushed version tag; pull requests and merges to `main` start none of it.

1. Open a pull request that bumps `version` in `Cargo.toml`, adds the version's section to `CHANGELOG.md`, and sets the new version as `softwareVersion` in `site/public/index.html` and in the supported-versions table of `SECURITY.md`. Its links must be absolute URLs: the section becomes the GitHub release notes. If the pull request changes `dist-workspace.toml`, run `dist plan` locally, since no CI runs it.
2. After it is merged, tag the merge commit on `main` and push the tag:

   ```sh
   git tag -s vX.Y.Z -m "RelicDig vX.Y.Z"
   git push origin vX.Y.Z
   ```

3. The tag starts the Release workflow, which builds every platform and creates the GitHub release. Do not create the release on GitHub's web page: the workflow then finds it already there and stops without uploading any files.
4. When Release succeeds, three workflows follow it: `install-check` installs the new version through the short links on every platform and checks that it reports that version, `pages` deploys the website from `main` once it has checked that `main`'s site files are the release's, and `npm` publishes `agents/playwright` as `@relicdig/playwright` at the release's version (only when the `NPM_TOKEN` secret exists; a prerelease goes to the `next` tag). A prerelease tag (`vX.Y.Z-rc.1`) skips `install-check` and `pages`.

### Accounts the maintainers set up once

These need TestRelic's own accounts, so the build cannot do them. None of them is in place yet:

- **OAuth apps** for `relicdig auth login` without `--with-token` or `--client-id`: a GitHub App with device flow, a gitlab.com application and a multi-tenant Microsoft Entra app (settings in [Git providers](docs/providers.md#the-oauth-apps-testrelic-registers)). Their client IDs are compiled in when `RELICDIG_GITHUB_CLIENT_ID`, `RELICDIG_GITLAB_CLIENT_ID` and `RELICDIG_AZURE_CLIENT_ID` are set in the build's environment; for releases, add a step to `.github/build-setup.yml` that sets them from repository variables (it has none yet) and run `dist generate`. Until then, `auth login` for those providers stops with exit code 2 and points to `--with-token`.
- **Live provider tests**: test accounts on GitHub, GitLab, Bitbucket and Azure DevOps, private repositories with an open pull request each, and the secrets and variables listed in [Git providers](docs/providers.md#live-tests) (`.github/workflows/live.yml` reads them); each part skips until its settings exist.
- **npm**: an npm organisation owning the `@relicdig` scope, and an automation token in the `NPM_TOKEN` repository secret. The `npm` workflow then publishes `@relicdig/playwright` after the next release; until then the package is installed from `agents/playwright` (see its README).
- **Homebrew**: a public `testrelic-ai/homebrew-tap` repository and a `HOMEBREW_TAP_TOKEN` secret that can push to it; then add `"homebrew"` to `installers`, `tap = "testrelic-ai/homebrew-tap"` and `publish-jobs = ["homebrew"]` in `dist-workspace.toml` and run `dist generate`. Do this only once the tap and secret exist: the publish job fails the release without them.
- **winget**: a package in Microsoft's `microsoft/winget-pkgs` repository for the Windows archive of each release, submitted as a pull request there (for example with Microsoft's `wingetcreate`). The release workflow has no winget step yet (`installers` in `dist-workspace.toml` are `shell` and `powershell`).
- **Code signing**: an Azure Artifact Signing (Windows) profile and an Apple Developer ID (macOS) with notarization credentials. The release workflow does not sign anything yet.
