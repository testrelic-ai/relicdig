# shop-next

The shop from [`shop-vite`](../shop-vite) as a Next.js 16 App Router app in TypeScript. It shows proxy mode with Next.js, and how RelicDig measures the code Next.js runs on the server, test by test:

- `app/App.tsx` is a client component (`'use client'`) with the same forms, the same bug and the same five Playwright tests (the spec files are shop-vite's, byte for byte). Its inputs and buttons stay disabled until React has hydrated the page, so Playwright, which waits for an enabled element, never types into HTML the server sent before React ran.
- `app/page.tsx` (a Server Component, rendered for every request) and `app/layout.tsx` run on the server.
- The checkout is a route handler, `app/api/checkout/route.ts`, which sends the receipt 50 ms after its response.
- The coupon check is a server action, `app/actions.ts` (`'use server'`); Next.js posts each call to the page's URL.
- `app/format.ts` is used by both: App shows the total with it, and the route handler writes it into the receipt.

The frontend and the backend both have `root: app`. RelicDig splits the files by their first lines: `'use client'` files (App, Heading, api) are frontend only, server-only files (page, layout, the route handler, the `'use server'` file) are backend only, and `format.ts` is in both, with its own IDs in the backend (`app/format.ts [backend:next]` in the results). `frontend.proxy.backend: next` makes the backend `next` the frontend's dev server: RelicDig starts `next dev` with its Node collector attached, and the gateway fronts it.

You need Node.js 20.9 or later (Next.js 16's requirement). Then:

```sh
npm ci                       # Next.js, React, TypeScript
(cd tests && npm ci && npx playwright install chromium)
relicdig run                 # next dev (Turbopack)
```

The other ways to run it:

| Command | What runs |
| --- | --- |
| `relicdig run` | `next dev` with Turbopack (`relicdig.yaml`): index source maps in the browser and on the server |
| `relicdig -c relicdig.webpack.yaml run` | `next dev --webpack`: every module is an `eval` string with its own inline source map |
| `npx next build`, then `relicdig -c relicdig.start.yaml run` | `next start`, the production server: minified chunks with the browser source maps `productionBrowserSourceMaps` turns on |
| `relicdig run --workers 2` | Two stacks, each with its own `next dev` |
| `relicdig serve` | One stack and no tests: use the shop through the gateway URL it prints, edit a component, press Enter for the report |

`next dev` allows one server per build folder, so `next.config.ts` gives each RelicDig worker its own `distDir` (`.next-w0`, `.next-w1`, ...; `RD_WORKER` is the worker's index) during `next dev` only: `next build` and `next start` keep `.next`. Next.js adds each build folder to `tsconfig.json` when it is missing; the committed file already lists `.next`, `.next-w0` and `.next-w1`, so runs with one or two workers leave it as it is. `next.config.ts` also turns off the `AGENTS.md` file and the upgrade checks `next dev` would otherwise write and run. `next-env.d.ts` is rewritten on every start and is not committed. `tsconfig.json` sets `"strict": true`, where a `tsconfig.json` that Next.js writes has `false`: `next build` checks the types, and the result types in `App.tsx` need strict mode.

`SHOP_BROWSER_MAPS=off npx next build` builds without browser source maps. `next start` then serves chunks that nothing maps to the `.tsx` files: no frontend block can be hit, and the run's `results.json` and `summary.md` get a `frontend_not_instrumented` warning that names `productionBrowserSourceMaps`. The server code is still measured.

One test fails on purpose (the frontend reads `message` where the route handler sends `error`), so `relicdig run` exits with 1.

## Results

Blocks hit per test, frontend and backend, the same with Turbopack and with webpack, with one worker and with two:

| Test | Frontend (16 blocks) | Backend (13 blocks) | Requests |
| --- | --- | --- | --- |
| checkout › declined card shows error | 9 | 6 | `POST /api/checkout 402` |
| checkout › empty card number blocked | 6 | 3 | none |
| checkout › guest pays with card | 9 | 7 | `POST /api/checkout 201` |
| coupon › apply valid coupon | 7 | 4 | `POST / 200` (the server action) |
| coupon › reject expired coupon | 7 | 5 | `POST / 200` |

The frontend is shop-vite's, plus the `useEffect` callback that marks the page hydrated, minus api.ts's coupon request (a server action here). Every test also runs `Page()`, `RootLayout()` and the server's copy of `formatTotal()`; "guest pays" runs the route handler's `sendReceipt()` and its `setTimeout` callback, though they run after the response.

Under `next start` the backend is the same. The minifier removes frontend blocks: it inlines `formatTotal()` into `App()` and turns both `if (!result.ok) … else …` into `?:` expressions, so each test hits one or two blocks fewer (7, 5, 7, 5 and 5 in the order above), and the lines of those blocks count as missed.

The per-test results are in [`tests/golden/shop-next.json`](../../tests/golden/shop-next.json) (`next dev`) and [`tests/golden/shop-next-start.json`](../../tests/golden/shop-next-start.json) (`next start`). RelicDig's own end-to-end tests, `RELICDIG_E2E_NEXT=1 cargo test -p relicdig --test examples shop_next -- --test-threads=1`, compare runs with both bundlers, with two workers and under `next start` with those files, check the warning without browser maps, and run `relicdig serve` while editing `app/App.tsx`: the page updates in place, and the coupon handler, which first runs after the edit, is recorded from the updated code. `relicdig.docker.yaml` runs `next dev` in a Compose service (`compose.yaml`) for RelicDig's Docker tests on Linux.
