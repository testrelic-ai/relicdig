# shop-vite

The shop from [`shop-node`](../shop-node) as a Vite + React + TypeScript app under `vite dev`, with the backend in TypeScript run by `tsx` (no build step). It shows proxy mode: the gateway fronts Vite's dev server, counters in Vite's output count for the `.tsx` source through Vite's source maps, and HMR works through the gateway.

You need Node.js 20.19+ or 22.12+ (Vite 8's requirement). Then:

```sh
npm ci                       # Vite, React, tsx
(cd tests && npm ci && npx playwright install chromium)
relicdig run                 # or: relicdig serve, then open the gateway URL
```

`relicdig serve` starts the same stack with no tests and prints the gateway's URL: use the shop there, edit a component to see HMR, and press Enter (or Ctrl+C) to write a report of the session. `relicdig run --workers 4` runs four stacks, each with its own dev server: the start command in `relicdig.yaml` passes `--bypass-lock`, and `frontend/vite.config.ts` gives each worker its own `cacheDir`.

One test fails on purpose (the frontend reads `message` where the backend sends `error`), so `relicdig run` exits with 1. The per-test results are in [`tests/golden/shop-vite.json`](../../tests/golden/shop-vite.json) and explained in [decision 0011](../../docs/decisions/0011-proxy-mode.md). RelicDig's own end-to-end tests, `RELICDIG_E2E=1 cargo test -p relicdig --test examples shop_vite -- --test-threads=1`, compare a run with that file, with one stack and with `--workers 4`, check that every module maps through Vite's source maps with no warning, and run `relicdig serve` while editing `Heading.tsx` to check that the page updates in place.

## The same frontend under webpack

`relicdig -c relicdig.webpack.yaml run` serves the same frontend with webpack-dev-server instead of Vite (`webpack.config.cjs`, Babel for TypeScript and JSX; it needs Node.js 22.18 or later on Node.js 22, or 24.11 or later, as Babel 8 asks). The config has no `devtool`, so webpack uses its development default, `eval`: each module is an `eval` string that ends with a `sourceURL` and has no source map. The gateway puts counters in each module and matches it to the file its `sourceURL` names, by block names. In this app that loses nothing: the blocks and lines hit equal those of the Vite run. Each of the four files with blocks gets a `no_sourcemap` warning, since its lines come from the scanned file and not from a map. The run's results, warnings included, are in [`tests/golden/shop-vite-webpack.json`](../../tests/golden/shop-vite-webpack.json); `shop_vite_webpack_eval_matches_golden` checks them with `RELICDIG_E2E=1`.
