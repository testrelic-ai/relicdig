'use client';

import { useEffect, useState } from 'react';
import Help from './Help';

type Item = { name: string; price: number };
type CouponReply = { status: string; percent?: number };

const ITEM_PRICE = 25;

function formatMoney(amount: number): string {
  return `$${amount.toFixed(2)}`;
}

export default function Cart() {
  const [items, setItems] = useState<Item[]>([]);
  const [discount, setDiscount] = useState(0);
  const [code, setCode] = useState('');
  const [message, setMessage] = useState('');
  const [showHelp, setShowHelp] = useState(false);
  const [hydrated, setHydrated] = useState(false);

  // Tests wait for this before they click, so no click lands before React hydrates.
  useEffect(() => {
    setHydrated(true);
  }, []);

  function addItem() {
    setItems((prev) => [...prev, { name: `Item ${prev.length + 1}`, price: ITEM_PRICE }]);
    setMessage('Item added');
  }

  function total(): number {
    let sum = 0;
    for (const item of items) {
      sum += item.price;
    }
    return sum - (sum * discount) / 100;
  }

  async function applyCoupon(input: string) {
    const res = await fetch('/api/coupon', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ code: input }),
    });
    const reply = (await res.json()) as CouponReply;
    if (reply.status === 'ok') {
      setDiscount(reply.percent ?? 0);
      setMessage(`Coupon ${input} applied`);
    } else if (reply.status === 'expired') {
      setDiscount(0);
      setMessage('Coupon expired');
    } else {
      setDiscount(0);
      setMessage('Unknown coupon');
    }
  }

  return (
    <section id="cart" data-hydrated={hydrated ? 'true' : 'false'}>
      <p id="count">{items.length} item(s)</p>
      <button id="add" onClick={addItem}>
        Add item
      </button>
      <input
        id="coupon-input"
        placeholder="Coupon code"
        value={code}
        onChange={(e) => setCode(e.target.value)}
      />
      <button id="apply" onClick={() => applyCoupon(code)}>
        Apply
      </button>
      <p id="message">{message}</p>
      <p id="total">{formatMoney(total())}</p>
      <button id="help" onClick={() => setShowHelp(true)}>
        Help
      </button>
      {showHelp && <Help />}
    </section>
  );
}
