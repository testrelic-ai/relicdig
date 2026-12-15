# Security policy

RelicDig is developed and maintained by [TestRelic AI](https://testrelic.ai). We take security reports seriously and appreciate responsible disclosure.

## Reporting a vulnerability

**Please do not report security vulnerabilities in public issues, pull requests or discussions.**

Report privately, in either of these ways:

- **GitHub:** [report a vulnerability](https://github.com/testrelic-ai/relicdig/security/advisories/new) (Security tab → "Report a vulnerability"). This opens a private advisory that only you and the maintainers can see.
- **Email:** [security@testrelic.ai](mailto:security@testrelic.ai)

Please include what you can of:

- the RelicDig version (`relicdig --version`) and your operating system;
- what is affected (a command, the report, an installer, the release pipeline, the website) and the impact you see;
- steps or a minimal project that reproduces it;
- whether the issue is already public or known to others.

We will acknowledge your report, keep you informed while we investigate and fix it, and publish a GitHub security advisory when a fix is released. With your permission we credit you in the advisory.

We ask that you give us a reasonable opportunity to fix the issue before any public disclosure, and that you avoid accessing or modifying data that is not yours. Do not test against TestRelic's production systems, including the Ostra API, without prior written authorization; a local build of RelicDig and your own projects are all you need to test RelicDig.

## Supported versions

| Version | Supported |
| --- | --- |
| 0.3.x (latest release) | Yes |
| 0.2.x | No: upgrade to the latest release |
| 0.1.x (published as RelicStratum) | No: upgrade to the latest release |

Fixes are released as a new version; there are no backports while RelicDig is before 1.0.

## Scope

In scope: this repository and what it ships.

- **The `relicdig` command** (and its `trdig` alias): for example, writing outside the run folder, leaking an API key, or a flaw in how it handles a project, its config or a model's answer.
- **Git credentials and repositories:** for example, a provider token reaching a log, a process's arguments, `.git/config` or the run folder; a hook from a cloned repository running; or a repository's commands running without the one-time approval or `--yes`.
- **The pull request comment** `relicdig publish` posts: for example, source code or a token ending up in it.
- **The code RelicDig places inside your app and test suite:** the browser prelude (`agents/browser/`), the Node bootloader (`agents/node/`), the Python agent (`agents/python/`), the .NET probe and build hook (`agents/dotnet/`), and the fixture-mode package `@relicdig/playwright` (`agents/playwright/`).
- **The gateway and the coverage collectors:** they listen on `127.0.0.1` only, and only while a run, a `relicdig serve` session or `relicdig doctor --start` is in progress (`run --gateway-host` makes the gateway listen on another address, with a warning); the Python agent and the .NET probe also require a per-run token. With backends in Docker, the inspector and the agent listen inside the container and are published on the host's `127.0.0.1` only.
- **The HTML report** (`assets/report/`): for example, script injection through test titles, error messages, source code or AI suggestions.
- **AI-suggested tests:** model answers are untrusted; for example, a way to get a draft written outside the test folder or run instead of shown.
- **Installers and releases:** `relicdig-installer.sh`, `relicdig-installer.ps1`, the release workflow, checksums and attestations, and the `npm` workflow that publishes `@relicdig/playwright`.
- **The website** at [testrelic-ai.github.io/relicdig](https://testrelic-ai.github.io/relicdig/).

Out of scope:

- **Running RelicDig on a project you don't trust.** RelicDig starts the backend and runs the test command your config names, exactly as `npm test` would. Treat `relicdig.yaml` as code, and the repositories its Git sources name too: once you approve their commands (or pass `--yes`), RelicDig runs them.
- **Local attackers on the same machine during a run.** The gateway, the Node inspector, the Python agent and the .NET probe listen on loopback; a process already running as you can reach them (and read the agent's or the probe's token from the app's environment), as it could reach your app.
- **Vulnerabilities in the app under test**, or in third-party dependencies that do not affect RelicDig. Report those upstream; tell us if RelicDig is affected.
- **The executables are not code-signed yet.** This is known: macOS and Windows may warn when an archive is downloaded in a browser.
- **The third-party services** a user chooses for AI-suggested tests, and the is.gd link shortener behind the short install links.

## Verifying a release

Every release on [GitHub Releases](https://github.com/testrelic-ai/relicdig/releases) carries SHA-256 checksums (`sha256.sum`) and a build provenance attestation for each archive, created by this repository's release workflow:

```sh
gh attestation verify relicdig-x86_64-unknown-linux-musl.tar.xz --repo testrelic-ai/relicdig
```

Release tags are signed. How RelicDig handles keys, network access and the report is described in the [security and privacy model](docs/architecture.md#security-and-privacy-model), and the [security review](docs/security.md) lists each default control, where it lives and what tests it.
