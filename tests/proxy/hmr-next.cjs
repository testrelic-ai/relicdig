// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
//
// Hot reloading of a Next.js client component through the RelicDig gateway:
//   node tests/proxy/hmr-next.cjs <gateway URL> <examples/shop-next/app/App.tsx>
// Opens the app through the gateway, waits until React has hydrated the page
// and Next.js's HMR socket is connected, then edits the coupon button's label
// and the message onApply() shows, and checks the page updates in place (no
// reload). Then it applies a coupon: onApply() runs for the first time, in
// the edited code, so the session's hits for it can only come from the
// update. The file is restored at the end. PLAYWRIGHT_MODULE points at an
// installed @playwright/test.
'use strict';

const fs = require('node:fs');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || '@playwright/test');

const [url, file] = process.argv.slice(2);
if (!url || !file) {
  console.error('usage: node hmr-next.cjs <gateway URL> <App.tsx>');
  process.exit(2);
}

const LABEL = '>Apply</button>';
const MESSAGE = 'setMessage(`Coupon ${code} applied`);';

async function waitFor(check, ms, what) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await check()) return;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`timed out waiting for ${what}`);
}

(async () => {
  const original = fs.readFileSync(file, 'utf8');
  if (!original.includes(LABEL) || !original.includes(MESSAGE)) {
    throw new Error(`${file} has no ${LABEL} or ${MESSAGE}`);
  }
  const edited = original
    .replace(LABEL, '>Apply (hot)</button>')
    .replace(MESSAGE, 'setMessage(`Coupon ${code} applied (hot)`);');
  const browser = await chromium.launch();
  try {
    const page = await browser.newPage();
    const logs = [];
    page.on('console', (m) => logs.push(m.text()));
    await page.goto(url, { timeout: 120_000 });
    await page.waitForSelector('main[data-hydrated="true"]', { timeout: 120_000 });
    await waitFor(() => logs.some((l) => l.includes('[HMR] connected')), 30_000, "Next.js's HMR socket through the gateway");
    // A reload would start a new window without this. (The App Router calls
    // history.replaceState on start, so counting navigations would not tell.)
    await page.evaluate(() => {
      window.__relicdigMarker = 42;
    });
    const label = () => page.evaluate(() => document.querySelector('#apply')?.textContent);
    try {
      // Edit the file, and edit it again every few seconds until the update
      // lands: a file watcher that is still starting up can miss the first write.
      for (let i = 0; ; i++) {
        fs.writeFileSync(file, `${edited}// edit ${i}\n`);
        const until = Date.now() + 8000;
        while (Date.now() < until && (await label()) !== 'Apply (hot)') await new Promise((r) => setTimeout(r, 100));
        if ((await label()) === 'Apply (hot)') break;
        if (i === 7) {
          throw new Error(`the page never showed the edit; console:\n${logs.slice(-20).join('\n')}`);
        }
      }
      // Let an update for an earlier write, still on its way, land first.
      await new Promise((r) => setTimeout(r, 2000));
      const marker = await page.evaluate(() => window.__relicdigMarker);
      if (marker !== 42) {
        throw new Error(`the page reloaded instead of updating in place; console:\n${logs.slice(-20).join('\n')}`);
      }
      // onApply() runs now for the first time, in the edited module.
      await page.fill('#coupon', 'SAVE10');
      await page.click('#apply');
      await page.waitForFunction(
        () => document.querySelector('#message')?.textContent === 'Coupon SAVE10 applied (hot)',
        null,
        { timeout: 30_000 },
      );
    } finally {
      fs.writeFileSync(file, original);
    }
    await waitFor(async () => (await label()) === 'Apply', 30_000, 'the restored file to show');
    console.log('HMR through the gateway: OK');
  } finally {
    await browser.close();
  }
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
