# 0009 — Renamed from RelicStratum to RelicDig

**Context.** The project was published on 2026-12-13 as RelicStratum (release v0.1.0). On 2026-12-14 TestRelic AI renamed it RelicDig, including the GitHub repository, and asked for a short command alongside the full one.

**Decision.**

- The product is **RelicDig**; the command, crate and every identifier use `relicdig`: the config file (`relicdig.yaml`, `.yml`, `.json`, `.txt`), the run folder (`.relicdig/`), environment variables (`RELICDIG_*`), the report's data variable (`RELICDIG_DATA`), the install folder (`~/.relicdig/bin`) and the release archives and installers (`relicdig-*`).
- The internal crates are `rd-*` (`rd-model`, `rd-config`, …), and the short environment variables and browser globals use `RD_` and `__rd`.
- The installers add **`trdig`** as an alias for `relicdig` (cargo-dist `bin-aliases`: a symlink, or a copy on Windows). `dig` was ruled out: it is the DNS lookup tool on macOS and most Linux systems, and the install folder comes first on `PATH`, so it would have replaced it.
- The install links are `https://is.gd/relicdig` and `https://is.gd/relicdig_ps`. The earlier `is.gd/relicstratum` links cannot be edited; they point at `releases/latest/download/relicstratum-installer.*`, which only v0.1.0 has, so they stop working once v0.2.0 is the latest release.
- The version moves to 0.2.0: the command, config file, run folder and environment variables all changed names, so existing setups need renaming (`relicstratum.yaml` → `relicdig.yaml`, `.relicstratum/` → `.relicdig/`, `RELICSTRATUM_*` → `RELICDIG_*`). There is no fallback to the old names.
- The logo, the "Strata Totem", stays: layers dug through suit the new name.

**Consequences.** GitHub redirects the old repository URLs (web, git, release downloads) to `testrelic-ai/relicdig`, but not the project site: it moves from `testrelic-ai.github.io/relicstratum/` to `testrelic-ai.github.io/relicdig/`. The v0.1.0 release keeps its RelicStratum assets. The live demo is the same shop-node run, with the tool's name updated.
