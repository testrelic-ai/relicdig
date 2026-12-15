import { lazy, Suspense, useEffect, useState } from 'react';

// Loaded on demand (its own webpack chunk), so only the help test runs it.
const Help = lazy(() => import('./Help'));

export type Line = { name: string; price: number };

export type CouponResult = { status: 'ok' | 'expired' | 'unknown'; percent: number };

export function couponResult(code: string): CouponResult {
  switch (code.trim().toUpperCase()) {
    case 'SAVE10':
      return { status: 'ok', percent: 10 };
    case 'OLD5':
      return { status: 'expired', percent: 0 };
    default:
      return { status: 'unknown', percent: 0 };
  }
}

export function total(lines: Line[], percent: number): string {
  const sum = lines.reduce((acc, line) => acc + line.price, 0);
  if (percent > 0) {
    return ((sum * (100 - percent)) / 100).toFixed(2);
  }
  return sum.toFixed(2);
}

export default function App() {
  const [lines, setLines] = useState<Line[]>([]);
  const [percent, setPercent] = useState(0);
  const [code, setCode] = useState('');
  const [message, setMessage] = useState('');
  const [ready, setReady] = useState(false);
  const [showHelp, setShowHelp] = useState(false);

  useEffect(() => {
    setReady(true);
  }, []);

  function addItem() {
    setLines((prev) => [...prev, { name: 'Widget', price: 25 }]);
  }

  function applyCoupon() {
    const result = couponResult(code);
    if (result.status === 'ok') {
      setPercent(result.percent);
      setMessage(`Coupon ${code} applied`);
    } else if (result.status === 'expired') {
      setMessage('Coupon expired');
    } else {
      setMessage('Unknown coupon');
    }
  }

  return (
    <main id="cart" data-ready={ready ? 'true' : 'false'}>
      <h1>Shop</h1>
      <button id="add" onClick={addItem}>
        Add widget
      </button>
      <p>
        Items: <span id="count">{lines.length}</span>
      </p>
      <p>
        Total: $<span id="total">{total(lines, percent)}</span>
      </p>
      <input id="coupon" value={code} onChange={(e) => setCode(e.target.value)} />
      <button id="apply" onClick={applyCoupon}>
        Apply
      </button>
      <p id="message">{message}</p>
      <button id="help" onClick={() => setShowHelp(true)}>
        Help
      </button>
      {showHelp && (
        <Suspense fallback={<p>Loading help...</p>}>
          <Help />
        </Suspense>
      )}
    </main>
  );
}
