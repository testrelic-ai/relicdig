// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
//
// Hot module replacement through the RelicDig gateway (milestone M4):
//   node tests/proxy/hmr.cjs <gateway URL> <component file to edit>
// Opens the app through the gateway, waits for Vite's HMR socket, edits the
// component's heading, and checks the page updates in place (no reload), then
// restores the file. PLAYWRIGHT_MODULE points at an installed @playwright/test.
'use strict';

const fs = require('node:fs');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || '@playwright/test');

const [url, file] = process.argv.slice(2);
if (!url || !file) {
  console.error('usage: node hmr.cjs <gateway URL> <file>');
  process.exit(2);
}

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
  if (!original.includes('<h1>Checkout</h1>;')) throw new Error(`${file} has no <h1>Checkout</h1>;`);
  const browser = await chromium.launch();
  try {
    const page = await browser.newPage();
    const logs = [];
    page.on('console', (m) => logs.push(m.text()));
    let navigations = 0;
    page.on('framenavigated', (f) => {
      if (f === page.mainFrame()) navigations++;
    });
    await page.goto(url);
    await page.waitForSelector('h1');
    await waitFor(() => logs.some((l) => l.includes('[vite] connected')), 20000, "Vite's HMR socket through the gateway");
    await page.evaluate(() => {
      window.__relicdigMarker = 42;
    });
    // Edit the file, and edit it again every few seconds until the update
    // lands: a file watcher that is still starting up can miss the first write.
    const hot = () => page.evaluate(() => document.querySelector('h1')?.textContent === 'Checkout (hot)');
    try {
      for (let i = 0; ; i++) {
        fs.writeFileSync(file, original.replace('<h1>Checkout</h1>;', `<h1>Checkout (hot)</h1>; // edit ${i}`));
        const until = Date.now() + 4000;
        while (Date.now() < until && !(await hot())) await new Promise((r) => setTimeout(r, 100));
        if (await hot()) break;
        if (i === 7) {
          throw new Error(`the page never showed the edit; console:\n${logs.slice(-20).join('\n')}`);
        }
      }
      const marker = await page.evaluate(() => window.__relicdigMarker);
      if (marker !== 42 || navigations !== 1) {
        throw new Error(`the page reloaded instead of updating in place (navigations ${navigations})`);
      }
    } finally {
      fs.writeFileSync(file, original);
    }
    await page.waitForFunction(() => document.querySelector('h1')?.textContent === 'Checkout', null, {
      timeout: 20000,
    });
    // Use the app after the update, so the session records some hits.
    await page.fill('#coupon', 'SAVE10');
    await page.click('#apply');
    await page.waitForFunction(() => document.querySelector('#message')?.textContent === 'Coupon SAVE10 applied');
    console.log('HMR through the gateway: OK');
  } finally {
    await browser.close();
  }
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
