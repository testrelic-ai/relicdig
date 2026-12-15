// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
// Browser code only: the payment goes to the route handler in
// api/checkout/route.ts. (The coupon is a server action, in actions.ts.)
'use client';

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

export async function pay(card: string, total: number): Promise<PayResult> {
  const { ok, data } = await post<PayResult>('/api/checkout', { card, total });
  return { ...data, ok };
}
