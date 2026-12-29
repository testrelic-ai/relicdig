// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

export type CouponResult = { ok: true; discount: number } | { ok: false; error: string };

export interface PayResult {
  ok: boolean;
  orderId?: number;
  message?: string;
}

async function post<T>(path: string, body: unknown): Promise<{ ok: boolean; data: T }> {
  const res = await fetch(path, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  return { ok: res.ok, data: (await res.json()) as T };
}

export async function applyCoupon(code: string, subtotal: number): Promise<CouponResult> {
  const { ok, data } = await post<{ discount: number; error: string }>('/api/coupons/apply', { code, subtotal });
  if (!ok) {
    return { ok: false, error: data.error };
  }
  return { ok: true, discount: data.discount };
}

export async function pay(card: string, total: number): Promise<PayResult> {
  const { ok, data } = await post<PayResult>('/api/checkout', { card, total });
  return { ...data, ok };
}
