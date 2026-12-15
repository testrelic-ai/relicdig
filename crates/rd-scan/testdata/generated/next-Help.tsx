'use client';

import { useState } from 'react';

// Rendered only after #help is clicked, so only the help test runs this code.
const TIPS = [
  'Add items with the Add item button',
  'SAVE10 takes 10% off the total',
  'Expired codes are refused',
];

function visibleTips(limit: number): string[] {
  const out: string[] = [];
  for (let i = 0; i < TIPS.length && i < limit; i++) {
    out.push(TIPS[i]);
  }
  return out;
}

export default function Help() {
  const [limit, setLimit] = useState(2);
  const tips = visibleTips(limit);

  function showMore() {
    if (limit < TIPS.length) {
      setLimit(limit + 1);
    }
  }

  return (
    <aside id="help-panel">
      <h2>Help</h2>
      <ul>
        {tips.map((tip) => (
          <li key={tip}>{tip}</li>
        ))}
      </ul>
      <button id="more-help" onClick={showMore}>
        More tips
      </button>
    </aside>
  );
}
