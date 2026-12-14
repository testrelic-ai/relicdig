# 0004 — One self-contained executable

**Context.** Users install one file. The CLI must not depend on Node, Python or any other runtime being installed for RelicDig itself; the app under test brings its own runtimes.

**Decision.**

- Everything RelicDig runs is Rust, linked into one binary: tree-sitter grammars (C, compiled in by `cc`), rustls with ring, no OpenSSL.
- Windows builds link the C runtime statically (`.cargo/config.toml`, `+crt-static`), so no Visual C++ redistributable is needed. Linux releases target `*-unknown-linux-musl` for fully static binaries. macOS binaries depend only on system libraries.
- The small pieces that have to run *inside* the user's own runtimes cannot be Rust: the browser prelude (JavaScript in the page), the Node bootloader (`--require`d by the user's Node), and from M5 the Python agent (`sitecustomize` inside the user's Python). They are MIT-licensed, embedded with `include_str!`, and written to a temp folder at run time.
- Internal crates are `publish = false`. `cargo install --git` works; publishing to crates.io would need the internal crates published first (open question for M9).
- Releases are built by `cargo-dist` (`dist-workspace.toml`): shell and PowerShell installers that download and unpack the binary, SHA-256 checksums, GitHub artifact attestations, the source archive and `THIRD_PARTY_LICENSES.html` from `cargo-about`.
- The installers put the executable in `~/.relicdig/bin` (or `$RELICDIG_HOME/bin`), not `~/.cargo/bin`: users need no Rust toolchain. The documented install commands use two permanent is.gd short links, `https://is.gd/relicdig` and `https://is.gd/relicdig_ps`, which redirect to `releases/latest/download/relicdig-installer.sh` and `.ps1`. They were chosen (2026-12-13) over a path on testrelic.ai or a subdomain because they need no infrastructure; they cannot be edited, and `releases/latest` keeps them current.

**Consequences.** `git` (2.31+, for `GIT_CONFIG_COUNT`; see [decision 0013](0013-cloud-git.md)) is still shelled out to for cloud sources (M6), by design: it keeps partial clone, sparse checkout and credential behaviour identical to what users run. Running a suite needs whatever the suite needs (Node and Playwright browsers for Playwright).
