// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
// Example shop frontend (Vite, React, TypeScript) used by RelicDig's
// end-to-end tests. Same behaviour as examples/shop-node, bug included.

import { useState, type FormEvent } from 'react';
import { applyCoupon, pay } from './api';
import { formatTotal } from './format';
import { Heading } from './Heading';

const SUBTOTAL = 100;

export function App() {
  const [discount, setDiscount] = useState(0);
  const [coupon, setCoupon] = useState('');
  const [card, setCard] = useState('');
  const [message, setMessage] = useState('');

  async function onApply(event: FormEvent) {
    event.preventDefault();
    const code = coupon.trim();
    const result = await applyCoupon(code, SUBTOTAL);
    if (!result.ok) {
      setMessage(result.error);
    } else {
      setDiscount(result.discount);
      setMessage(`Coupon ${code} applied`);
    }
  }

  async function onPay(event: FormEvent) {
    event.preventDefault();
    const number = card.replace(/\s+/g, '');
    if (!number) {
      setMessage('Enter a card number');
      return;
    }
    try {
      const result = await pay(number, SUBTOTAL - discount);
      if (!result.ok) {
        // Bug on purpose: the backend sends `error`, not `message`.
        setMessage(`Payment failed: ${result.message}`);
      } else {
        setMessage(`Paid. Order ${result.orderId}`);
      }
    } catch (err) {
      setMessage('Network error, try again');
    }
  }

  return (
    <main>
      <Heading />
      <p>
        Total: <strong id="total">{formatTotal(SUBTOTAL - discount)}</strong>
      </p>
      <form id="coupon-form" onSubmit={onApply}>
        <label>
          Coupon <input id="coupon" autoComplete="off" value={coupon} onChange={(e) => setCoupon(e.target.value)} />
        </label>
        <button id="apply" type="submit">Apply</button>
      </form>
      <form id="pay-form" onSubmit={onPay}>
        <label>
          Card number <input id="card" inputMode="numeric" autoComplete="off" value={card} onChange={(e) => setCard(e.target.value)} />
        </label>
        <button id="pay" type="submit">Pay</button>
      </form>
      <p id="message" role="status">{message}</p>
    </main>
  );
}
