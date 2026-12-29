# shop-vite

The shop from [`shop-node`](../shop-node) as a Vite + React + TypeScript app under `vite dev`, with the backend in TypeScript run by `tsx` (no build step). RelicDig uses it to check proxy mode (milestone M4): counters in Vite's output that count for the `.tsx` source through Vite's source maps, and HMR through the gateway.

```sh
npm ci                       # Vite, React, tsx
(cd tests && npm ci && npx playwright install chromium)
relicdig run                 # or: relicdig serve, then open the gateway URL
```

One test fails on purpose (the frontend reads `message` where the backend sends `error`), so `relicdig run` exits with 1. The per-test results are in [`tests/golden/shop-vite.json`](../../tests/golden/shop-vite.json) and explained in [decision 0011](../../docs/decisions/0011-proxy-mode.md).
