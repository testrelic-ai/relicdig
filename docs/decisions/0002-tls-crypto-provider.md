# 0002 — rustls with the ring crypto provider

**Context.** The spec requires `reqwest` with `rustls` and no OpenSSL. `reqwest` 0.13's `rustls` feature pulls in `aws-lc-rs`, whose C build needs CMake and, on Windows, NASM. Release binaries must build on every target, including static musl Linux, with nothing beyond a C compiler.

**Decision.** Build `reqwest` with `rustls-no-provider`, add `rustls` with the `ring` feature, and install the ring provider once at start-up in `main`. Certificate checks use `rustls-platform-verifier`, which trusts the OS certificate store (corporate TLS proxies keep working).

**Consequences.** `rustls` 0.23.48 deprecated `ring::default_provider()` because ring has no post-quantum key exchange; the call is marked `#[allow(deprecated)]` with a pointer here. When aws-lc-rs builds cleanly on all release targets (or ring gains ML-KEM), switch providers; it is a one-line change in `main.rs` plus the feature flags. TLS is used only by the model calls of AI-suggested tests ([decision 0007](0007-ai-suggested-tests.md)) and, from milestone M6, the Git providers' logins and APIs ([decision 0013](0013-cloud-git.md)); `git` itself brings its own TLS.
