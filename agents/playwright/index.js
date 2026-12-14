// SPDX-License-Identifier: MIT
// Copyright (c) 2026 TestRelic AI and RelicDig contributors
//
// @relicdig/playwright: RelicDig's fixture mode. Import `test` (and `expect`)
// from here instead of '@playwright/test'. Under `relicdig run --mode
// fixture`, each test tells RelicDig when it starts and ends, and waits while
// RelicDig resets and reads the backends' coverage, so the whole suite runs in
// one Playwright process per stack. Anywhere else it does nothing.
'use strict';

const path = require('node:path');
const base = require('@playwright/test');

const url = process.env.RELICDIG_FIXTURE_URL;

async function call(endpoint, body) {
  const res = await fetch(`${url}/${endpoint}`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  if (!res.ok) {
    throw new Error(`RelicDig ${endpoint}: ${res.status} ${await res.text()}`);
  }
}

const test = base.test.extend({
  // Auto fixture, set up before the test's own fixtures and torn down after
  // them, so the page has closed (and flushed its hits) before RelicDig reads.
  _relicdig: [
    async ({}, use, testInfo) => {
      if (!url) {
        await use();
        return;
      }
      if (testInfo.config.workers > 1 && testInfo.parallelIndex > 0) {
        throw new Error('RelicDig fixture mode runs one test at a time per stack; use --workers=1');
      }
      const file = path.relative(testInfo.project.testDir, testInfo.file).split(path.sep).join('/');
      await call('test-begin', {
        project: testInfo.project.name,
        file,
        title: testInfo.titlePath.slice(1).join(' › '),
        line: testInfo.line,
        repeat: testInfo.repeatEachIndex,
      });
      await use();
      await call('test-end', {
        status: testInfo.status,
        error: testInfo.error ? testInfo.error.message || String(testInfo.error) : null,
      });
    },
    { auto: true },
  ],
});

module.exports = { ...base, test, default: test };
