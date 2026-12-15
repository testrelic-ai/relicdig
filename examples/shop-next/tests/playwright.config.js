// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
const { defineConfig } = require('@playwright/test');

// The only contract with RelicDig: read the base URL from an env var.
const baseURL = process.env.E2E_BASE_URL || 'http://127.0.0.1:3000';

module.exports = defineConfig({
  testDir: '.',
  // `next dev` compiles a page or route on its first request, which can take
  // a while on a small CI runner.
  timeout: 90_000,
  expect: { timeout: 10_000 },
  reporter: 'list',
  use: { baseURL, headless: true, serviceWorkers: 'block' },
  projects: [{ name: 'chromium', use: { browserName: 'chromium' } }],
});
