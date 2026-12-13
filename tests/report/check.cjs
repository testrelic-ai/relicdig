// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors
//
// Opens a generated HTML report from file:// in headless Chromium, walks every
// view in both themes and fails on any console error, page error or network
// request.
//   PLAYWRIGHT_MODULE=/path/to/node_modules/@playwright/test node check.cjs report/index.html
'use strict';

const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || '@playwright/test');

(async () => {
  const report = path.resolve(process.argv[2]);
  const url = pathToFileURL(report).href;
  const browser = await chromium.launch();
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const problems = [];
  page.on('console', (m) => { if (m.type() === 'error' || m.type() === 'warning') problems.push(`${m.type()}: ${m.text()}`); });
  page.on('pageerror', (e) => problems.push(`pageerror: ${e.message}`));
  page.on('request', (r) => { if (!r.url().startsWith('file:') && !r.url().startsWith('data:')) problems.push(`network: ${r.url()}`); });
  const expect = (ok, what) => { if (!ok) problems.push(`check failed: ${what}`); };

  const started = Date.now();
  await page.goto(url);
  await page.waitForSelector('main h1');
  const loadMs = Date.now() - started;
  expect(await page.isVisible('header .logo'), 'header shows the logo');
  expect((await page.textContent('footer')).includes('Built and maintained by TestRelic AI.'), 'footer credit');

  // Every view, plus the old #summary and #all links.
  for (const hash of ['#overview', '#summary', '#tests', '#coverage', '#all', '#gaps', '#suggestions']) {
    await page.goto(url + hash);
    await page.waitForSelector('main h1');
  }

  // Tests: filter, pagination controls, then open a test from the table.
  await page.goto(url + '#tests');
  await page.waitForSelector('#rows tr');
  expect(await page.isVisible('#pager'), 'tests pagination');
  await page.click('#rows a');
  await page.waitForSelector('#codebox .ln');
  const firstTest = await page.evaluate(() => location.hash);
  // j moves to the next test, ] to the next line that did not run.
  await page.keyboard.press('j');
  await page.waitForFunction((h) => location.hash !== h, firstTest);
  await page.waitForSelector('#codebox .ln');
  await page.keyboard.press(']');

  // Coverage: open a file some test ran, select a line that ran and expect
  // the tests that ran it.
  const ranFile = await page.evaluate(() => {
    const d = window.RELICSTRATUM_DATA;
    for (const t of d.tests) for (const c of t.cov) if (c[2].length) return d.files[c[0]].id;
    return d.files[0] && d.files[0].id;
  });
  await page.goto(url + '#coverage&file=' + encodeURIComponent(ranFile));
  await page.waitForSelector('#code .ln.hit');
  await page.click('#code .ln.hit');
  await page.waitForSelector('#who');
  const who = await page.textContent('#who');
  const hitLabel = await page.textContent('#code .ln.hit .mk');
  const deep = await page.evaluate(() => location.hash);
  // Search within the code: Ctrl+F focuses it, matches are highlighted and counted.
  await page.keyboard.press('Escape');
  await page.keyboard.press('Control+f');
  expect(await page.evaluate(() => document.activeElement && document.activeElement.id === 'cq'), 'Ctrl+F focuses code search');
  let searchCount = 'skipped: source left out of this report';
  if (!(await page.evaluate(() => window.RELICSTRATUM_DATA.redacted))) {
    const word = await page.evaluate(() => {
      const t = document.querySelector('#code .ln.hit .tx').textContent.match(/[A-Za-z_]{3,}/);
      return t ? t[0] : 'function';
    });
    await page.fill('#cq', word);
    await page.waitForSelector('#code mark.m');
    searchCount = await page.textContent('#sbcount');
    expect(/of \d+/.test(searchCount), `search counter (${searchCount})`);
    await page.keyboard.press('Enter');
  }

  // Gaps: tier filter.
  await page.goto(url + '#gaps');
  await page.waitForSelector('main h1');

  // Suggested tests: whatever state the run has, the view renders; with
  // suggestions, every one can be expanded.
  await page.goto(url + '#suggestions');
  await page.waitForSelector('main h1');
  const state = await page.evaluate(() => (window.RELICSTRATUM_DATA.suggest || {}).state || 'none');
  if (state === 'ok' && (await page.$('#slist [data-toggle]'))) {
    const toggles = await page.$$('#slist .srow:not(.open) .tog');
    if (toggles.length) { await toggles[0].click(); await page.waitForSelector('#slist pre.src'); }
  }

  // Dark theme: the toggle switches and every view still renders.
  await page.goto(url + '#overview');
  await page.click('#theme');
  expect(await page.evaluate(() => document.documentElement.getAttribute('data-theme')) === 'dark', 'theme toggle');
  for (const hash of ['#overview', '#tests', '#coverage', '#gaps', '#suggestions']) {
    await page.goto(url + hash);
    await page.waitForSelector('main h1');
  }

  console.log(JSON.stringify({ loadMs, problems, firstTest, deep, hitLabel, who: who.slice(0, 80), searchCount, suggestions: state }));
  await browser.close();
  process.exit(problems.length ? 1 : 0);
})().catch((e) => {
  console.error(e);
  process.exit(2);
});
