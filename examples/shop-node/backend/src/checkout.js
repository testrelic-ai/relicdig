// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

const orders = new Map();
const receipts = [];
let nextOrder = 1000;

function chargeCard(card, total) {
  const declined = card.endsWith('0002');
  return { ok: !declined, chargeId: `ch_${card.slice(-4)}_${Math.round(total * 100)}` };
}

function sendReceipt(order) {
  receipts.push({ orderId: order.id, sentAt: Date.now() });
  console.log(`receipt sent for order ${order.id}`);
}

function checkout({ card, total }) {
  if (!card) {
    return { status: 400, body: { error: 'Card number required' } };
  }
  const charge = chargeCard(card, total);
  if (!charge.ok) {
    return { status: 402, body: { error: 'Card declined' } };
  }
  const order = { id: nextOrder++, total, chargeId: charge.chargeId };
  orders.set(order.id, order);
  // The receipt goes out after the response, like a real job queue would.
  setTimeout(() => {
    sendReceipt(order);
  }, 50);
  return { status: 201, body: { orderId: order.id } };
}

function refund({ orderId }) {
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

module.exports = { checkout, refund, receipts };
