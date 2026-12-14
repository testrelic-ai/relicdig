// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

export interface Order {
  id: number;
  total: number;
  chargeId: string;
  refunded?: boolean;
}

export interface Reply {
  status: number;
  body: object;
}

const orders = new Map<number, Order>();
export const receipts: { orderId: number; sentAt: number }[] = [];
let nextOrder = 1000;

function chargeCard(card: string, total: number): { ok: boolean; chargeId: string } {
  const declined = card.endsWith('0002');
  return { ok: !declined, chargeId: `ch_${card.slice(-4)}_${Math.round(total * 100)}` };
}

function sendReceipt(order: Order): void {
  receipts.push({ orderId: order.id, sentAt: Date.now() });
  console.log(`receipt sent for order ${order.id}`);
}

export function checkout({ card, total }: { card?: string; total: number }): Reply {
  if (!card) {
    return { status: 400, body: { error: 'Card number required' } };
  }
  const charge = chargeCard(card, total);
  if (!charge.ok) {
    return { status: 402, body: { error: 'Card declined' } };
  }
  const order: Order = { id: nextOrder++, total, chargeId: charge.chargeId };
  orders.set(order.id, order);
  // The receipt goes out after the response, like a real job queue would.
  setTimeout(() => {
    sendReceipt(order);
  }, 50);
  return { status: 201, body: { orderId: order.id } };
}

export function refund({ orderId }: { orderId: number }): Reply {
  const order = orders.get(orderId);
  if (!order) {
    return { status: 404, body: { error: 'Unknown order' } };
  }
  if (order.refunded) {
    return { status: 409, body: { error: 'Already refunded' } };
  }
  order.refunded = true;
  return { status: 200, body: { refunded: order.id } };
}
