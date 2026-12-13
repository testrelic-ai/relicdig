// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors
// Example shop frontend used by RelicStratum's end-to-end tests.

const state = { subtotal: 100, discount: 0 };
const totalEl = document.querySelector('#total');
const messageEl = document.querySelector('#message');
const couponForm = document.querySelector('#coupon-form');
const payForm = document.querySelector('#pay-form');

function render() {
  const total = state.subtotal - state.discount;
  totalEl.textContent = `$${total.toFixed(2)}`;
}

async function applyCoupon(code) {
  const res = await fetch('/api/coupons/apply', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ code, subtotal: state.subtotal }),
  });
  const data = await res.json();
  if (!res.ok) {
    messageEl.textContent = data.error;
  } else {
    state.discount = data.discount;
    messageEl.textContent = `Coupon ${code} applied`;
    render();
  }
}

couponForm.addEventListener('submit', async (event) => {
  event.preventDefault();
  await applyCoupon(document.querySelector('#coupon').value.trim());
});

payForm.addEventListener('submit', async (event) => {
  event.preventDefault();
  const number = document.querySelector('#card').value.replace(/\s+/g, '');
  if (!number) {
    messageEl.textContent = 'Enter a card number';
    return;
  }
  try {
    const res = await fetch('/api/checkout', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ card: number, total: state.subtotal - state.discount }),
    });
    const data = await res.json();
    if (!res.ok) {
      // Bug on purpose: the backend sends `error`, not `message`.
      messageEl.textContent = `Payment failed: ${data.message}`;
    } else {
      messageEl.textContent = `Paid. Order ${data.orderId}`;
    }
  } catch (err) {
    messageEl.textContent = 'Network error, try again';
  }
});

render();
