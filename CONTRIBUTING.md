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
cargo test --workspace
cargo deny check
```

End-to-end tests need Node and the example suites installed:

```sh
(cd examples/shop-node/tests && npm ci && npx playwright install chromium)
RELICDIG_E2E=1 cargo test -p relicdig --test examples
```

Golden files change only on purpose: regenerate with `RELICDIG_BLESS=1` and review every changed line by hand. Snapshot tests use `insta`; review `.snap.new` files with `cargo insta review` (or rerun with `INSTA_UPDATE=always` and read the diff).

Record any decision the build spec leaves open in `docs/decisions/NNNN-title.md` (context, decision, consequences).

## Documentation and the wiki

The documentation lives in `docs/`. The [wiki](https://github.com/testrelic-ai/relicdig/wiki) is generated from it by `.github/workflows/wiki.yml` on every merge to `main` that changes `docs/`, so edit `docs/`, not the wiki: changes made in the wiki are replaced on the next merge. Link between docs with relative paths (`configuration.md#ai-suggested-tests`, `decisions/0010-csharp-dotnet.md`); the generator turns them into wiki links. Check the links before you open a pull request (CI runs the same check):

```sh
node .github/scripts/docs-to-wiki.cjs --check
```

A new page in `docs/` shows up in the wiki's Home and sidebar by itself; a new main guide (not a decision) also gets a line in the `MAIN` list at the top of the script.

## Releasing (maintainers)

Release CI runs only for a pushed version tag; pull requests and merges to `main` start none of it.

1. Open a pull request that bumps `version` in `Cargo.toml` and adds the version's section to `CHANGELOG.md`. Its links must be absolute URLs: the section becomes the GitHub release notes. If the pull request changes `dist-workspace.toml`, run `dist plan` locally, since no CI runs it.
2. After it is merged, tag the merge commit on `main` and push the tag:

   ```sh
   git tag -s vX.Y.Z -m "RelicDig vX.Y.Z"
   git push origin vX.Y.Z
   ```

3. The tag starts the Release workflow, which builds every platform and creates the GitHub release. Do not create the release on GitHub's web page: the workflow then finds it already there and stops without uploading any files.
4. When Release succeeds, three workflows follow it: `install-check` installs the new version through the short links on every platform and checks that it reports that version, `pages` deploys the website from `main` once it has checked that `main`'s site files are the release's, and `npm` publishes `agents/playwright` as `@relicdig/playwright` at the release's version (only when the `NPM_TOKEN` secret exists; a prerelease goes to the `next` tag). A prerelease tag (`vX.Y.Z-rc.1`) skips `install-check` and `pages`.

### Accounts the maintainers set up once

These need TestRelic's own accounts, so the build cannot do them:

- **OAuth apps** for `relicdig auth login` without `--client-id`: a GitHub App with device flow, a gitlab.com application and a multi-tenant Microsoft Entra app (see [Git providers](docs/providers.md)). Their client IDs are compiled in from `RELICDIG_GITHUB_CLIENT_ID`, `RELICDIG_GITLAB_CLIENT_ID` and `RELICDIG_AZURE_CLIENT_ID` in the release build's environment (`.github/build-setup.yml`).
- **Live provider tests**: the accounts, private repositories and secrets that `.github/workflows/live.yml` lists; each part skips until its secrets exist.
- **npm**: an npm organisation owning the `@relicdig` scope, and an automation token in the `NPM_TOKEN` repository secret.
- **Homebrew**: a public `testrelic-ai/homebrew-tap` repository and a `HOMEBREW_TAP_TOKEN` secret that can push to it; then add `"homebrew"` to `installers`, `tap = "testrelic-ai/homebrew-tap"` and `publish-jobs = ["homebrew"]` in `dist-workspace.toml` and run `dist generate`. Do this only once the tap and secret exist: the publish job fails the release without them.
- **Code signing**: an Azure Artifact Signing (Windows) profile and an Apple Developer ID (macOS) with notarization credentials.
