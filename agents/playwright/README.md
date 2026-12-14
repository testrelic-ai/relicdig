# @relicdig/playwright

Fixture mode for [RelicDig](https://github.com/testrelic-ai/relicdig). Import `test` and `expect` from this package instead of `@playwright/test`:

```js
const { test, expect } = require('@relicdig/playwright');
```

Then run `relicdig run --mode fixture` (or set `run: { mode: fixture }`). The whole suite runs in one Playwright process per stack instead of one process per test; before and after each test the fixture waits while RelicDig resets and reads the backends' coverage. That saves Playwright's start-up (about 1.5–2 s) on every test.

Outside `relicdig run --mode fixture` the fixture does nothing, so the suite runs as usual. MIT licensed.
