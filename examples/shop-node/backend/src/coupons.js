// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

const COUPONS = {
  SAVE10: { percent: 10, expires: '2099-12-31' },
  OLD20: { percent: 20, expires: '2020-01-01' },
  BIG50: { percent: 50, expires: '2099-12-31', minSubtotal: 500 },
};

function applyCoupon({ code, subtotal }) {
  const coupon = COUPONS[String(code || '').toUpperCase()];
  if (!coupon) {
    return { ok: false, body: { error: 'Unknown coupon' } };
  }
  if (new Date(coupon.expires) < new Date()) {
    return { ok: false, body: { error: 'Coupon expired' } };
  }
  if (coupon.minSubtotal && subtotal < coupon.minSubtotal) {
    return { ok: false, body: { error: `Spend $${coupon.minSubtotal} to use this coupon` } };
  }
  const discount = Math.round(subtotal * coupon.percent) / 100;
  return { ok: true, body: { discount } };
}

module.exports = { applyCoupon };
