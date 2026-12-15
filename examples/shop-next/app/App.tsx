// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
// Example shop frontend as a Next.js client component, used by RelicDig's
// end-to-end tests. Same behaviour as examples/shop-vite, bug included.
'use client';

import { useEffect, useState, type FormEvent } from 'react';
import { applyCoupon } from './actions';
import { pay } from './api';
import { formatTotal } from './format';
import { Heading } from './Heading';

const SUBTOTAL = 100;

export function App() {
  const [hydrated, setHydrated] = useState(false);
  const [discount, setDiscount] = useState(0);
  const [coupon, setCoupon] = useState('');
  const [card, setCard] = useState('');
  const [message, setMessage] = useState('');

  // The server sends the page as HTML before React runs in the browser. The
  // inputs and buttons stay disabled until then, so Playwright, which waits
  // for an enabled element, never types or clicks too early.
  useEffect(() => {
    setHydrated(true);
  }, []);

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
    <main data-hydrated={hydrated ? 'true' : 'false'}>
      <Heading />
      <p>
        Total: <strong id="total">{formatTotal(SUBTOTAL - discount)}</strong>
      </p>
      <form id="coupon-form" onSubmit={onApply}>
        <label>
          Coupon <input id="coupon" autoComplete="off" disabled={!hydrated} value={coupon} onChange={(e) => setCoupon(e.target.value)} />
        </label>
        <button id="apply" type="submit" disabled={!hydrated}>Apply</button>
      </form>
      <form id="pay-form" onSubmit={onPay}>
        <label>
          Card number <input id="card" inputMode="numeric" autoComplete="off" disabled={!hydrated} value={card} onChange={(e) => setCard(e.target.value)} />
        </label>
        <button id="pay" type="submit" disabled={!hydrated}>Pay</button>
      </form>
      <p id="message" role="status">{message}</p>
    </main>
  );
}
