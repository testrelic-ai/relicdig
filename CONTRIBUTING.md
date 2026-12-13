# Contributing

Thanks for helping. A few rules keep the project consistent and its licensing clean.

## Developer Certificate of Origin

Every commit needs a `Signed-off-by:` trailer certifying the [Developer Certificate of Origin](https://developercertificate.org/). Use `git commit -s`. A CI check rejects pull requests with unsigned-off commits.

## Licensing

- Rust code and everything else is GPL-3.0-or-later. Every Rust file starts with:

  ```rust
  // SPDX-License-Identifier: GPL-3.0-or-later
  // Copyright (C) 2026 TestRelic AI and RelicStratum contributors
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
RELICSTRATUM_E2E=1 cargo test -p relicstratum --test examples
```

Golden files change only on purpose: regenerate with `RELICSTRATUM_BLESS=1` and review every changed line by hand. Snapshot tests use `insta`; review `.snap.new` files with `cargo insta review` (or rerun with `INSTA_UPDATE=always` and read the diff).

Record any decision the build spec leaves open in `docs/decisions/NNNN-title.md` (context, decision, consequences).
