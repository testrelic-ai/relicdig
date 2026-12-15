// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
// The coupon check as a server action: App.tsx calls applyCoupon() and
// Next.js sends the call to the server as a POST to the page's URL. Same
// rules as examples/shop-vite's backend/src/coupons.ts.
'use server';

interface Coupon {
  percent: number;
  expires: string;
  minSubtotal?: number;
}

type CouponResult = { ok: true; discount: number } | { ok: false; error: string };

const COUPONS: Record<string, Coupon> = {
  SAVE10: { percent: 10, expires: '2099-12-31' },
  OLD20: { percent: 20, expires: '2020-01-01' },
  BIG50: { percent: 50, expires: '2099-12-31', minSubtotal: 500 },
};

export async function applyCoupon(code: string, subtotal: number): Promise<CouponResult> {
  const coupon: Coupon | undefined = COUPONS[String(code || '').toUpperCase()];
  if (!coupon) {
    return { ok: false, error: 'Unknown coupon' };
  }
  if (new Date(coupon.expires) < new Date()) {
    return { ok: false, error: 'Coupon expired' };
  }
  if (coupon.minSubtotal && subtotal < coupon.minSubtotal) {
    return { ok: false, error: `Spend $${coupon.minSubtotal} to use this coupon` };
  }
  const discount = Math.round(subtotal * coupon.percent) / 100;
  return { ok: true, discount };
}
