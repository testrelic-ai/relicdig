# Install

RelicStratum ships as one executable per platform. It has no runtime dependencies of its own: no Node, no Python, no OpenSSL, and on Windows no Visual C++ redistributable.

| Platform | Target |
| --- | --- |
| Linux x86_64 | `x86_64-unknown-linux-musl` (static) |
| Linux aarch64 | `aarch64-unknown-linux-musl` (static) |
| macOS Apple silicon | `aarch64-apple-darwin` |
| macOS Intel | `x86_64-apple-darwin` |
| Windows x86_64 | `x86_64-pc-windows-msvc` (static C runtime) |

## Release installers

Release builds (milestone M9) are published by `cargo-dist` with checksums and artifact attestations:

```sh
# Linux and macOS
curl -fsSL https://github.com/testrelic-ai/relicstratum/releases/latest/download/relicstratum-installer.sh | sh
```

```powershell
# Windows
powershell -ExecutionPolicy Bypass -c "irm https://github.com/testrelic-ai/relicstratum/releases/latest/download/relicstratum-installer.ps1 | iex"
```

Each release also carries the source archive, `LICENSE` and `THIRD_PARTY_LICENSES.html`.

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
