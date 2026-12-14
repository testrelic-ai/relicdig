# @relicdig/playwright

Fixture mode for [RelicDig](https://github.com/testrelic-ai/relicdig): the whole suite runs in one Playwright process per stack instead of one process per test, which saves Playwright's start-up (about 1.5–2.5 s) on every test. MIT licensed.

## Install

Until the package is on npm, install it from a clone of RelicDig:

```sh
npm install --install-links --save-dev path/to/relicdig/agents/playwright
```

`--install-links` copies the folder instead of linking it, so the package finds your project's `@playwright/test`. [`examples/shop-node/tests-fixture`](https://github.com/testrelic-ai/relicdig/tree/main/examples/shop-node/tests-fixture) does the same with a `file:` dependency and `install-links=true` in its `.npmrc`. The package needs `@playwright/test` 1.40 or later and Node.js 18 or later.

## Use

Import `test` and `expect` from this package instead of `@playwright/test`. Everything else `@playwright/test` exports is passed through, and type declarations are included.

```js
const { test, expect } = require('@relicdig/playwright');
```

Then run `relicdig run --mode fixture` (or set `run: { mode: fixture }` in the config). Before and after each test the fixture tells RelicDig, through the gateway, and waits while RelicDig resets and reads the backends' coverage. Each stack runs one test at a time; with `--workers N`, each of the N stacks runs its share of the suite in its own Playwright process.

In fixture mode, a test whose file still imports from `@playwright/test` never reports to RelicDig and is recorded as `infra_error` (not run). Outside fixture mode the fixture does nothing, so the suite runs as usual.

More in [Parallel stacks, fixture mode and repeats](https://github.com/testrelic-ai/relicdig/blob/main/docs/configuration.md#parallel-stacks-fixture-mode-and-repeats).
