# 0005 — The shop-node example and its golden file were rebuilt

**Context.** The spec's golden table for `examples/shop-node` comes from the `e2e-cov` prototype's sample app. The prototype was not available when v1 was built, so the example had to be written again from the spec's description: five Playwright tests, an async receipt sent 50 ms after the checkout response, a declined-card test that fails, and 10 frontend and 19 backend blocks.

**Decision.** `examples/shop-node` was written to that description: a static frontend (`frontend/src/app.js`, served in serve mode), a dependency-free `node:http` backend (`server.js`, `coupons.js`, `checkout.js`) and two spec files. The declined-card test fails on purpose because the frontend reads `data.message` where the backend sends `error`. The per-test results were checked line by line by hand and match the spec's table exactly:

| Test | Frontend blocks | Backend blocks | Requests |
| --- | --- | --- | --- |
| apply valid coupon | 4/10 | 4/19 | 1 |
| reject expired coupon | 4/10 | 5/19 | 1 |
| guest pays with card | 3/10 | 7/19 | 1 |
| declined card shows error (fails) | 3/10 | 6/19 | 1 |
| empty card number blocked | 3/10 | 0/19 | 0 |

The union is 9/10 frontend and 11/19 backend blocks (the prototype's union numbers differ because its app differed).

The backend also contains a module-level, function-free crash drill (`SHOP_CRASH_ONCE`), used only by `relicstratum.crash.yaml` to test crash recovery. It adds no blocks.

**Consequences.** `tests/golden/shop-node.json` holds block names, hit and missed lines per file, request lines and stable IDs per test. Regenerate it with `RELICSTRATUM_E2E=1 RELICSTRATUM_BLESS=1 cargo test -p relicstratum --test examples` and review the diff by hand.
