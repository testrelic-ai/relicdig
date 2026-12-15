// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
// Checkout as a Next.js route handler (POST /api/checkout). Same rules as
// examples/shop-vite's backend/src/checkout.ts.

import { formatTotal } from '../../format';

interface Order {
  id: number;
  total: number;
  chargeId: string;
}

let nextOrder = 1000;

function chargeCard(card: string, total: number): { ok: boolean; chargeId: string } {
  const declined = card.endsWith('0002');
  return { ok: !declined, chargeId: `ch_${card.slice(-4)}_${Math.round(total * 100)}` };
}

function sendReceipt(order: Order): void {
  console.log(`receipt sent for order ${order.id} (${order.chargeId}): ${formatTotal(order.total)}`);
}

export async function POST(request: Request) {
  const { card, total } = (await request.json()) as { card?: string; total: number };
  if (!card) {
    return Response.json({ error: 'Card number required' }, { status: 400 });
  }
  const charge = chargeCard(card, total);
  if (!charge.ok) {
    return Response.json({ error: 'Card declined' }, { status: 402 });
  }
  const order: Order = { id: nextOrder++, total, chargeId: charge.chargeId };
  // The receipt goes out after the response, like a real job queue would.
  setTimeout(() => {
    sendReceipt(order);
  }, 50);
  return Response.json({ orderId: order.id }, { status: 201 });
}
