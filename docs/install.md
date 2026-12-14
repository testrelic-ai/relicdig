# Install

RelicDig ships as one executable per platform. It has no runtime dependencies of its own: no Node, no Python, no OpenSSL, and on Windows no Visual C++ redistributable.

| Platform | Target |
| --- | --- |
| Linux x86_64 | `x86_64-unknown-linux-musl` (static) |
| Linux aarch64 | `aarch64-unknown-linux-musl` (static) |
| macOS Apple silicon | `aarch64-apple-darwin` |
| macOS Intel | `x86_64-apple-darwin` |
| Windows x86_64 | `x86_64-pc-windows-msvc` (static C runtime) |

## One-line install

No Rust, Node or Python needed.

```sh
# Linux and macOS
curl -fsSL https://is.gd/relicdig | sh
```

```powershell
# Windows, in PowerShell
irm https://is.gd/relicdig_ps | iex

# Windows, from cmd.exe
powershell -ExecutionPolicy Bypass -c "irm https://is.gd/relicdig_ps | iex"
```

The short links redirect to the installers of the latest release; these are the same commands with the full URLs:

```sh
curl -fsSL https://github.com/testrelic-ai/relicdig/releases/latest/download/relicdig-installer.sh | sh
```

```powershell
irm https://github.com/testrelic-ai/relicdig/releases/latest/download/relicdig-installer.ps1 | iex
```

The installer picks the archive for your platform, puts `relicdig` in `~/.relicdig/bin` (or `$RELICDIG_HOME/bin`) together with `trdig`, a short alias for it (a symlink, or a copy on Windows), and adds that folder to your `PATH`. Open a new terminal afterwards, then run `relicdig --version` or `trdig --version`. The alias comes from the installers only; with `cargo install` you get `relicdig`.

| Variable | Effect |
| --- | --- |
| `RELICDIG_INSTALL_DIR` | Install into this folder instead |
| `RELICDIG_NO_MODIFY_PATH=1` | Leave `PATH` and shell profiles alone |

To install a specific version, use that release's installer, for example `https://github.com/testrelic-ai/relicdig/releases/download/v0.3.0/relicdig-installer.sh`. Releases before v0.2.0 were published under the earlier name RelicStratum.

## Release archives

Each [release](https://github.com/testrelic-ai/relicdig/releases) is built by `cargo-dist` and carries, for every platform above, an archive with the executable, `LICENSE`, `README.md`, `CHANGELOG.md` and `THIRD_PARTY_LICENSES.html`, plus SHA-256 checksums (`sha256.sum`, and a `.sha256` file next to each archive), the source archive and the two installers. To install by hand, unpack the archive for your platform and put the executable on your `PATH`.

Every archive has a build provenance attestation; with the GitHub CLI you can check that a download was built by this repository's release workflow:

```sh
gh attestation verify relicdig-x86_64-unknown-linux-musl.tar.xz --repo testrelic-ai/relicdig
```

The executables are not code-signed yet. The installers are not affected, but an archive downloaded in a browser can make macOS Gatekeeper or Windows SmartScreen warn before the first run.

## Uninstall

If you logged in to a Git provider, start while `relicdig` is still installed: run `relicdig auth logout <provider>` (with `--host` for a self-hosted server) for each login `relicdig auth status` lists. It removes the tokens from the OS keychain and from `credentials.toml`.

Then delete `~/.relicdig` (on Windows `%USERPROFILE%\.relicdig`) and remove its `bin` folder from your `PATH`. On Windows the installer added it to the user `PATH`. On Linux and macOS it added a line to your shell profiles (such as `.profile`, `.bashrc` and `.zshrc`; for fish, `~/.config/fish/conf.d/relicdig.env.fish`) that sources `env.sh` (for fish, `env.fish`) from `~/.config/relicdig` (`$XDG_CONFIG_HOME/relicdig` when that is set); remove that line.

Last, delete RelicDig's config and cache folders ([where they are](providers.md#where-credentials-come-from)): they hold the list of logins, the clone cache, the approvals of remote commands and, on Linux and macOS, the installer's `env.sh` and `env.fish`. Each project's run folder, `.relicdig/` next to its config file, can go too.

## From source

Rust 1.85 or later (edition 2024) and a C compiler (for the tree-sitter grammars):

```sh
cargo install --git https://github.com/testrelic-ai/relicdig relicdig
# or, in a checkout
cargo build --release -p relicdig   # target/release/relicdig
```

## Other channels

- **`cargo install`** builds RelicDig from source with a Rust toolchain (see above); you get `relicdig` without the `trdig` alias.
- **`@relicdig/playwright`**, the MIT package for [fixture mode](configuration.md#parallel-stacks-fixture-mode-and-repeats), is not on npm yet: a release workflow publishes it once the maintainers' npm token is set up. Until then, install it from a clone with `npm install --install-links --save-dev path/to/relicdig/agents/playwright`.
- **Homebrew** and **winget** packages, and signed Windows and macOS binaries, are planned; they need accounts and certificates the maintainers set up. On Windows an antivirus may scan a new unsigned `relicdig.exe` for a few seconds the first time it starts.

## What your project needs

RelicDig itself needs nothing else. To run a suite it needs what the suite needs:

- **Playwright suites:** Node.js 18 or later and the Playwright browsers (`npx playwright install chromium`).
- **Fixture mode** (`--mode fixture`): the `@relicdig/playwright` package (see [Other channels](#other-channels)), which needs `@playwright/test` 1.40 or later.
- **Node backends:** Node.js 18 or later on `PATH`. A TypeScript backend also needs a loader such as `tsx` in its project (`NODE_OPTIONS=--import tsx`; see [configuration](configuration.md)).
- **.NET backends and C# tests:** the .NET SDK 8 or later on `PATH` (`dotnet`). For Playwright for .NET, its browsers too: `pwsh bin/Debug/<tfm>/playwright.ps1 install chromium` after building the test project.
- **Python backends:** Python 3.8 or later with `coverage>=7.4` installed in the backend's environment (`pip install "coverage>=7.4"`). In Docker, the image needs it.
- **Backends or a dev server in Docker Compose:** a local container engine (a remote `DOCKER_HOST` is refused) with Compose v2: 2.17 or later, or 2.24.4 or later when your Compose files publish ports or name containers. CI tests Docker Engine on Linux; Docker Desktop on macOS and Windows, and Podman (`docker.cli: podman`), are not tested yet. See [configuration](configuration.md#docker).
- **Git sources, `impact` and `publish`:** `git` 2.31 or later on `PATH` (see [Git providers](providers.md)).

`relicdig doctor` checks what your config needs (git, Node.js, Playwright and its Chromium, coverage.py, the .NET SDK, Docker and Compose), each Git source's credential and ref, free ports, and the settings that break per-test coverage. It prints a fix for each problem and exits with code 3 when something must be fixed. `relicdig doctor --start` also starts your stack once and stops it. Without a config it checks git and Node.js only.
