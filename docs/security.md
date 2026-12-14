# Security

RelicDig holds Git credentials, opens debugger ports into running backends and runs commands from your repositories, so its defaults are meant to be safe without configuration. It sends no telemetry: the only network calls it makes are the ones you configure (Git providers, an `ai` provider for `suggest`, your dev servers and containers). To report a vulnerability, see [SECURITY.md](https://github.com/testrelic-ai/relicdig/blob/main/SECURITY.md).

## Review against the v1 checklist

This is the milestone M9 review of the controls the v1 build spec requires, with where each one lives and what tests it.

| Risk | Control | Where | Tested by |
| --- | --- | --- | --- |
| Token leak through logs | Every log line goes through a redaction layer that replaces known token shapes (`ghp_`, `gho_`, `ghu_`, `ghs_`, `ghr_`, `github_pat_`, `glpat-`, `ATATT`, JWTs) and every secret RelicDig loads (tokens, refresh tokens, and the Git `Authorization` header built from them) with `[REDACTED]`. Tokens are `secrecy::SecretString` and never `Debug`-printed. Errors printed at exit are redacted too. | `crates/relicdig/src/logging.rs`, `gitsrc::register` | `logging` unit tests; `git_sources.rs` greps the `-vv` log file, stdout and stderr for the token and its Base64 form; `impact.rs` checks `publish -vv` output |
| Token leak through process lists or `.git/config` | Git authenticates only through `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_n`/`GIT_CONFIG_VALUE_n` environment variables (`http.<url>.extraHeader`), never argv, URLs or config files; `GIT_TERMINAL_PROMPT=0` | `crates/rd-git/src/cache.rs` | `git_sources.rs`: a Git smart-HTTP server that requires the header, then the raw argv of every git process and every file in the mirror and worktree are grepped for the token |
| Token at rest | OS keychain (Keychain, Credential Manager, Secret Service through pure-Rust backends); a plain file only with `auth login --insecure-storage`, written owner-only (mode 0600 on Unix) | `crates/rd-git/src/creds.rs` | `git_sources.rs` (`--with-token` into the 0600 file, `auth status` never printing the token, `logout`) |
| Inspector and agent ports | The V8 inspector (`--inspect-brk=127.0.0.1:<port>`, or the bootloader's `inspector.open`) and the Python agent listen on 127.0.0.1 only, on a fresh random port per stack, and close with the backend. For local backends RelicDig pins `RELICDIG_INSPECT_HOST` and `RELICDIG_AGENT_HOST` to 127.0.0.1, so a value in your environment cannot widen them. In Docker they listen on 0.0.0.0 inside the container only so Docker can forward them, and are published on the host as `127.0.0.1::<port>`. No flag binds the inspector to all interfaces on the host. | `rd-collect` `node.rs`, `python.rs`, `docker/overrides.rs`; `agents/node/boot.cjs`; `agents/python/relicdig_agent` | `docker.rs` checks the override publishes on 127.0.0.1 only; the agent tests start it on loopback |
| Gateway | Binds 127.0.0.1 on a random port. `run --gateway-host 0.0.0.0` (for browsers in containers) prints a warning. Private endpoints sit under `/__relicdig/<nonce>/`, with a random nonce per stack; hits and fixture calls with another nonce get 404. | `crates/rd-gateway`, `commands/run.rs` | `rd-gateway` tests (`hits_map_to_block_ids_and_need_the_nonce`, `fixture_calls_wait_for_the_run`) |
| Python agent control API | Every call needs the random `RELICDIG_TOKEN` in `x-relicdig-token`, compared in constant time; in Docker the token reaches Compose as an environment variable and is never written to the override file | `agents/python/relicdig_agent/control.py`, `rd-collect` `python.rs` | `python_agent.rs` (wrong or missing token refused); `docker.rs` (no token in the override) |
| Cloned repositories | No hooks run (`core.hooksPath` points at an empty folder), and submodules are fetched only with `submodules: true` | `crates/rd-git/src/cache.rs` | `cache.rs` plants a `post-checkout` hook in the mirror and checks it never runs |
| Running a project's commands | `install` and `start` run code from the configured repositories. The first run of a remote source's commands shows them and asks once (remembered per repository and command set); non-interactive runs need `--yes` | `crates/relicdig/src/approve.rs` | `git_sources.rs` (non-interactive run without `--yes` refused, exit 2) |
| Source code in reports | The HTML report contains source; `--redact-source` leaves it out and keeps line numbers and block names. `publish` and the Markdown summary never contain code, only names, paths and line numbers | `rd-report` | `never_contains_source_code`; the report check runs with and without sources |
| Supply chain | `cargo-deny` checks advisories, licences, bans (no OpenSSL) and sources on every pull request. Releases are built by `cargo-dist` with SHA-256 checksums and GitHub artifact attestations, and ship the source archive and `THIRD_PARTY_LICENSES.html` | `deny.toml`, `dist-workspace.toml`, `.github/workflows/ci.yml` | the `cargo-deny` CI job; `install-check` after each release |

## Found and fixed in this review

- **Loopback pinning.** Before M9, a `RELICDIG_INSPECT_HOST` or `RELICDIG_AGENT_HOST` set in the user's own shell reached local backends started through `start:` commands, so the inspector or agent could have listened on more than loopback. RelicDig now sets both to 127.0.0.1 for every local backend.
- **Fixture endpoints.** `test-begin` and `test-end` parse their bodies with axum's typed JSON extractor (content type and size checked) rather than deserializing raw bytes.

## Things to know

- **The inspector is code execution.** While a run lasts, any process on the machine that finds the inspector's port can run code in the backend. Ports are random and loopback-only, but on a shared machine prefer containers or a dedicated CI runner.
- **`--gateway-host 0.0.0.0` exposes your app.** Everyone who can reach the machine can use the app and its backends through the gateway for the run's duration.
- **Dev servers and backends are yours.** RelicDig starts the commands in your config with your environment; it adds only its own variables (`PORT`, `RD_WORKER`, the agent or bootloader settings).
