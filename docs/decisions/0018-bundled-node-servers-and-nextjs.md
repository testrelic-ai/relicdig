# 0018 — Bundled Node servers and Next.js server code

**Context.** Next.js runs Server Components, route handlers and server actions from bundles. `next dev` forks a child process (`next/dist/server/lib/start-server.js`) that runs the app; `next start` runs chunks under `.next/server`, with index source maps in files next to them. Release 0.3.0 measured none of it: the Node bootloader opened the inspector only in a process whose main script was under `root` (the `next dev` child never got it, or two processes fought over its port), the correlator matched V8 scripts to scanned files by exact path, and only inline source maps were read ([decision 0008](0008-typescript-backends.md)). A Next.js app also holds browser and server code in one folder, so a frontend and a backend with overlapping roots scanned the same files, with the same file and block IDs, and the two tiers' coverage of a shared file ended up in one record. The browser side is [decision 0017](0017-index-maps-and-eval-modules.md).

**Decisions.**

1. **Which process is measured** (`agents/node/boot.cjs`, on the real path of the main script, so a `node_modules/.bin/next` link counts as `next/dist/bin/next`). In this order:
   - `backend[].process` (new, Node backends RelicDig starts): a glob on that path (`**`, `*`, `?`; a glob that does not start at the root matches the end of the path). When set, nothing else is checked.
   - Next.js: `next start` (`next/dist/bin/next` with `start`) and the `next dev` child (`start-server.js` with `NEXT_PRIVATE_WORKER` set) are measured; every other process under `node_modules/next/` or `node_modules/@next/` (the `next dev` parent, build workers, telemetry) is not.
   - Never: jest-worker children, the TypeScript compiler, npm, npx, pnpm, yarn and corepack.
   - Otherwise, as before: the main script is under `root`, or under the source folder and outside `node_modules`.
2. **A bundled script counts when its source map names one of your files.** The collector keeps a V8 script that is a scanned file (as before), or whose source map has a source that is a scanned file of this backend. The map comes from `Debugger.scriptParsed`'s `sourceMapURL`: a `data:` URL, or a file joined to the script's URL, percent-decoded and read from disk (in Docker, through the backend's `path_map`). This is decided before the script's source is fetched, so library chunks of several MB are never copied. Scripts under `node_modules`, `node:` and `about:` are skipped; a script with a `?id=` query (Turbopack's server hot reload) uses the inspector's source and its inline map. Map sources resolve with `rd_srcmap::classify_source`: file paths as they are, relative paths against the map file's folder (Turbopack's production `../../../app/page.tsx`), project paths (`webpack://`, `turbopack:///[project]/`) from the backend root up to its source folder; sources in the map's `ignoreList`, other `turbopack:///[…]` roots and `__nextjs-internal-proxy` are dropped. Each map file is read and parsed once per run (newest read kept, keyed by path, length and modification time), off the async threads.
3. **Correlation through the map** (`rd_correlate::MapRemap`). Each byte of the file on disk maps to every byte of the script built from it, from the nearest mapping on the same line; a block ran when any of them ran. One script can hold several files, and one file can be in several scripts (Next.js builds Server Components and server-side rendering in separate layers, and splits chunks), so each script is painted once per test and a file's coverage is the union over all its scripts. In a bundle, a line with no mapping of its own (a JSX closing tag) takes the status of its block. A script whose map's `sourcesContent` for a file differs from the file on disk (a byte order mark and CRLF ignored) does not count for that file, with a `source_mismatch` warning. Scripts that are your files, and their inline maps (TypeScript through `tsx`), go the way decision 0008 describes.

   For bundled servers this replaces decision 0008's "only inline maps are read". Map files are read from disk at the first coverage read; their hash is not recorded, so a stale build is caught only through `sourcesContent`.
4. **A file in two tiers gets its own IDs in each.** When a backend scans a (source, path) that the frontend or an earlier backend also scans, that backend's copy gets IDs computed from `<source>/<path>#backend:<name>`, and its record in `results.json` gets `scope: "backend:<name>"` (a new optional field). The first role keeps the plain IDs, and with no scope the IDs are the same bytes as before. Every reader of `results.json` that assumed one record per path was changed:
   - LCOV writes one `SF` per path, the tiers merged (a line or branch is hit when any tier hit it);
   - Cobertura keeps a class per tier, and its totals count each (path, line) once;
   - the HTML report and `relicdig report` read and embed each source once;
   - `impact` looks at every record of a changed path, with each record's scoped block IDs;
   - `suggest` merges the records of a path.

   This holds for every project, not only Next.js: a backend whose root overlaps the frontend's (or an earlier backend's) now reports the shared files under new IDs. Tools that compare `results.json` across runs see new IDs for those records.
5. **File directives; `SCANNER_VERSION` 3.** The scanner records `'use client'`, `'use server'` and `import 'server-only'` on each scanned file. `SCANNER_VERSION` went from 2 to 3, so every scan cache is rebuilt once; block IDs did not change.
6. **Next.js tiers** (`frontend.framework`: `auto`, `next` or `none`; `auto` is `next` when a `next.config.{js,mjs,cjs,ts,mts}` is in `frontend.root` or a folder above it, up to the nearest folder with a `package.json` and never above the source folder). For a Next.js app:
   - the frontend leaves out server-only files: `'use server'` files, files that `import 'server-only'`, App Router special files (`page`, `layout`, `template`, `default`, `not-found`, `global-not-found`, `loading`, `route`, `forbidden`, `unauthorized`) and metadata files written in code (`sitemap`, `icon`, `apple-icon`, `opengraph-image` and `twitter-image` in any folder, the image ones with an optional digit; `robots` and `manifest` in `app/` itself) under the Next.js folder's `app/` or `src/app/` that do not say `'use client'`, `pages/api/**` and `pages/_document`, `middleware`, `proxy` and `instrumentation` in the Next.js folder or its `src/`, and `next.config.*`;
   - the backend that is the dev server (point 7) leaves out `'use client'` files: their browser code is the frontend's, and their server-side render is not counted;
   - every other file is in both tiers, the backend's copy with scoped IDs (point 4). That is right for a module both sides use, but it also holds for a Server Component that is not a special file (a component with no directive that only Server Components import, the App Router's default): its frontend copy can never run. Telling the two apart needs the import graph (the `'use client'` files and what they import, with `tsconfig` path aliases and bundler aliases resolved), which RelicDig does not read. A wrong guess there would drop browser code from the frontend, which costs more than counting server code in it; `import 'server-only'` in such a file keeps it out.

   A file outside the Next.js folder is judged by its directives only. The scan prints what moved, e.g. "Next.js: 4 server-only files left out of the frontend".
7. **The dev server as a backend** (`frontend.proxy.backend: <name>`). That backend is the frontend's dev server: `proxy.start` and `proxy.upstream` must be left out, backends start before the gateway, and the gateway fronts `http://127.0.0.1:<that backend's port>` (in Docker, its relay port; the gateway also gets that backend's `path_map` for the container paths in the browser maps). Every request through the frontend proxy counts as in flight for the settle window. Requests that are not GET or HEAD (a server action posts to the page's URL) and requests under the backend's `routes` are recorded in the test's `requests` under the backend's name, with a `traceparent`. Next.js's own requests (`/_next…`, `/__nextjs…`, such as the dev overlay's POSTs when it shows an error) count as in flight but are not recorded. RelicDig sets `NEXT_TELEMETRY_DISABLED=1` for every dev server and backend it starts, unless it is already set.
8. **Warnings and checks.**
   - `backend_not_measured`, at the end of a run: a Node backend with scanned files none of whose V8 scripts was one of them or had a map that named one. The fix names `backend[].process`, and `experimental.serverSourceMaps` when scripts under `.next/server` had no map (`next build --webpack` writes none without it).
   - `relicdig doctor` finds the `next` calls behind a start command (npm, pnpm, yarn and bun scripts read from `package.json`, `npx next`, `node …/next/dist/bin/next`, a bare `next`, commands joined with `&&`) and reads the next.config of the folder Next.js runs in. It warns about `next dev` with more than one worker when next.config does not read `RD_WORKER` (and prints the per-worker `distDir` below), `next start` for the frontend without `productionBrowserSourceMaps`, and `next build --webpack` in a measured backend without `experimental.serverSourceMaps`. Its "no backend env uses `${RD_WORKER}`" warning leaves out a Next.js backend whose next.config reads `RD_WORKER`.
   - `next dev` allows one server per build folder. With several workers each needs its own `distDir`, during `next dev` only, so `next build` and `next start` keep `.next`:

     ```ts
     import { PHASE_DEVELOPMENT_SERVER } from 'next/constants';
     export default (phase: string) => ({
       distDir: phase === PHASE_DEVELOPMENT_SERVER && process.env.RD_WORKER ? `.next-w${process.env.RD_WORKER}` : '.next',
     });
     ```

**Example.** `examples/shop-next` (decision 0017) has `frontend.proxy.backend: next` and the backend `next` with `root: app`, like its frontend. The scan says "frontend: 4 files, 16 blocks", "backend next: 5 files, 13 blocks", "Next.js: 4 server-only files left out of the frontend", "Next.js: 3 'use client' files left out of backend `next`" and "backend `next`: 1 file also in an earlier tier, counted apart with its own IDs":

| File | Tier | Why | Blocks |
| --- | --- | --- | --- |
| `app/App.tsx`, `app/Heading.tsx`, `app/api.ts` | frontend | `'use client'` | 12, 1, 2 |
| `app/format.ts` | both; the backend's copy has scope `backend:next` | no directive: shared | 1 (`formatTotal()`) |
| `app/actions.ts` | backend | `'use server'` | 4: `applyCoupon()` and three `if`s |
| `app/api/checkout/route.ts` | backend | special file `route` | 6: `chargeCard()`, `sendReceipt()`, `POST()`, `if (!card)`, `if (!charge.ok)`, the `setTimeout` callback |
| `app/layout.tsx` | backend | special file `layout` | 1: `RootLayout()` |
| `app/page.tsx` | backend | special file `page` (`dynamic = 'force-dynamic'`) | 1: `Page()` |

Its per-test server results were checked by hand against the code. They are the same under `next dev` with Turbopack, `next dev --webpack`, two workers and `next start`, block for block and line for line:

| Test | Backend blocks | What ran on the server | Requests |
| --- | --- | --- | --- |
| declined card shows error (fails) | 6/13 | `POST()`, `chargeCard()`, `if (!charge.ok)`; `Page()`, `RootLayout()`, `formatTotal()` | `POST /api/checkout 402` |
| empty card number blocked | 3/13 | `Page()`, `RootLayout()`, `formatTotal()` | none |
| guest pays with card | 7/13 | `POST()`, `chargeCard()`, `sendReceipt()`, the `setTimeout` callback; `Page()`, `RootLayout()`, `formatTotal()` | `POST /api/checkout 201` |
| apply valid coupon | 4/13 | `applyCoupon()`; `Page()`, `RootLayout()`, `formatTotal()` | `POST / 200` (the server action) |
| reject expired coupon | 5/13 | `applyCoupon()`, `if (new Date(coupon.expires) < new Date())`; `Page()`, `RootLayout()`, `formatTotal()` | `POST / 200` |

- Every test loads `/`: the server renders `RootLayout()` and `Page()` (force-dynamic, so on every request) and, while it renders `App` into the HTML, the shared `formatTotal()`. That is the backend's copy of `format.ts`; `App.tsx` itself is `'use client'`, so its server render is not counted.
- The route handler sends the receipt from a `setTimeout` 50 ms after its response; `sendReceipt()` (which calls `formatTotal()` too) and the callback land in "guest pays", as on the other examples. "declined" (a card ending in 0002) gets a 402 and the frontend shows "Payment failed: undefined", the example's deliberate bug.
- The coupon tests call the server action, which Next.js posts to `/`. `SAVE10` expires in 2099 and has no minimum; `OLD20` expired in 2020, so `if (new Date(coupon.expires) < new Date())` runs. Nothing else depends on the date or the hour, so the results hold until 2099-12-31.
- Lines: in "guest pays", `route.ts` hits 16–18, 21–22, 25–27, 30–31, 34 and 36–39 and misses 28 and 32 (the two error returns); in "declined" it hits 16–18, 25–27 and 30–32 and misses 21–22, 28, 34 and 36–39. `actions.ts` hits 22–24, 27, 30 and 33–34 in "valid" (misses 25, 28 and 31), and 22–24, 27 and 28 in "expired" (misses 25, 30–31 and 33–34).
- No test reaches `if (!coupon)` (no unknown code), `if (coupon.minSubtotal …)` (no test of the minimum) or `if (!card)` (the frontend stops an empty card before any request).

On the second App Router app of decision 0017 (16 backend blocks: a page, a layout, a route handler, a server action and the scoped copy of a shared module), 11 backend blocks were hit in each of `next dev` with Turbopack, `next dev --webpack`, `next start` and two workers, with the same blocks per test; each coupon test ran its own `case` of the route handler and of the action, and never the other test's. Under `next start` the minifier inlined the page's `greeting()` into `Page()` as nested `?:`, and its branches still counted, through V8's ranges for each arm. With `next build --webpack` and no `experimental.serverSourceMaps`, 0 of 16 backend blocks were recorded, with the `backend_not_measured` warning naming the setting; with it, 11 of 16. Those two runs were made with the server work alone, before it was merged with the gateway work. Release 0.3.0 measured no server code in these modes: `next dev` as a backend stopped with "no inspector", or reported 0 blocks in both tiers.

**Consequences.**

- Server Components, route handlers and server actions are measured per test under `next dev` (either bundler) and `next start`; `next build --webpack` needs `experimental.serverSourceMaps: true`.
- The server-side render of a `'use client'` component is not counted, only its browser code.
- A Server Component that is not a special file is counted in the frontend tier too, where it never runs (point 6), and so is a Pages Router page's `getServerSideProps`; both lower the frontend's totals and show as frontend gaps in `relicdig suggest`.
- A backend whose root overlaps another role's reports the shared files under new IDs (point 4), and the first scan after the update rebuilds the scan cache (point 5).
- A stale `.next` is caught only when its maps carry `sourcesContent`.
- When `next dev` replaces its child process (the child exits with code 77, for example after a next.config change), the process RelicDig measures is gone. This should go the way of a backend crash (one restart), but it has not been run.
- Not run yet: a backend in Docker that is the dev server (the new Docker test of shop-next has not run), map loading through a Docker `path_map` (unit tests only), a server-side hot reload (`?id=` scripts; unit test only), Next.js versions other than 16.5.1, the Pages Router (`pages/api` is handled by the tier rules but untested), Linux, macOS and Node.js 22.
