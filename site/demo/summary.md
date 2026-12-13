<!-- relicstratum:summary -->
### RelicStratum · shop-node

**5 tests · 4 passed · 1 failed · frontend 9/10 blocks · backend 11/19 blocks**

#### Failed tests

| Test | Status | Points to | Error |
| --- | --- | --- | --- |
| checkout › declined card shows error | failed | frontend | Error: expect(locator).toHaveText(expected) failed |

#### Code no E2E test reaches (9 blocks)

- `frontend/src/app.js:57` catch (frontend)
- `backend/src/checkout.js:35` refund() (backend)
- `backend/src/checkout.js:19` if (!card) (backend)
- `backend/src/checkout.js:37` if (!order) (backend)
- `backend/src/checkout.js:40` if (order.refunded) (backend)
- `backend/src/coupons.js:12` if (!coupon) (backend)
- `backend/src/coupons.js:18` if (coupon.minSubtotal &amp;&amp; subtotal &lt; co…) (backend)
- `backend/src/server.js:32` if (req.method === 'POST' &amp;&amp; req.url ==…) (backend)
- `backend/src/server.js:40` catch (backend)

<sub>run 20261213T220007Z-48a19d · RelicStratum 0.1.0</sub>
