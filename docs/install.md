# Install

RelicStratum ships as one executable per platform. It has no runtime dependencies of its own: no Node, no Python, no OpenSSL, and on Windows no Visual C++ redistributable.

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
curl -fsSL https://is.gd/relicstratum | sh
```

```powershell
# Windows, in PowerShell
irm https://is.gd/relicstratum_ps | iex

# Windows, from cmd.exe
powershell -ExecutionPolicy Bypass -c "irm https://is.gd/relicstratum_ps | iex"
```

The short links redirect to the installers of the latest release; these are the same commands with the full URLs:

```sh
curl -fsSL https://github.com/testrelic-ai/relicstratum/releases/latest/download/relicstratum-installer.sh | sh
```

```powershell
irm https://github.com/testrelic-ai/relicstratum/releases/latest/download/relicstratum-installer.ps1 | iex
```

The installer picks the archive for your platform, puts `relicstratum` in `~/.relicstratum/bin` (or `$RELICSTRATUM_HOME/bin`) and adds that folder to your `PATH`. Open a new terminal afterwards, then run `relicstratum --version`.

| Variable | Effect |
| --- | --- |
| `RELICSTRATUM_INSTALL_DIR` | Install into this folder instead |
| `RELICSTRATUM_NO_MODIFY_PATH=1` | Leave `PATH` and shell profiles alone |

To install a specific version, use that release's installer, for example `https://github.com/testrelic-ai/relicstratum/releases/download/v0.1.0/relicstratum-installer.sh`.

## Release archives

Each [release](https://github.com/testrelic-ai/relicstratum/releases) is built by `cargo-dist` and carries, for every platform above, an archive with the executable, `LICENSE`, `README.md` and `THIRD_PARTY_LICENSES.html`, plus SHA-256 checksums (`sha256.sum`), the source archive and the two installers. To install by hand, unpack the archive for your platform and put the executable on your `PATH`.

Every archive has a build provenance attestation; with the GitHub CLI you can check that a download was built by this repository's release workflow:

```sh
gh attestation verify relicstratum-x86_64-unknown-linux-musl.tar.xz --repo testrelic-ai/relicstratum
```

The executables are not code-signed yet. The installers are not affected, but an archive downloaded in a browser can make macOS Gatekeeper or Windows SmartScreen warn before the first run.

## Uninstall

Delete `~/.relicstratum` (on Windows `%USERPROFILE%\.relicstratum`) and remove its `bin` folder from your `PATH`; the installer added it to your shell profile on Linux and macOS and to the user `PATH` on Windows.

## From source

Rust 1.85 or later (edition 2024) and a C compiler (for the tree-sitter grammars):

```sh
cargo install --git https://github.com/testrelic-ai/relicstratum relicstratum
# or, in a checkout
cargo build --release -p relicstratum   # target/release/relicstratum
```

## What your project needs

RelicStratum itself needs nothing else. To run a suite it needs what the suite needs:

- **Playwright suites:** Node.js and the Playwright browsers (`npx playwright install chromium`).
- **Node backends:** Node.js 18 or later on `PATH`.
- **Python backends (M5):** `coverage>=7.4` in the backend's environment.
- **Git sources (M6):** `git` 2.30 or later.

`relicstratum doctor` (M9) checks all of these and prints fixes.
