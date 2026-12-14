// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
const { defineConfig } = require('@playwright/test');

// The only contract with RelicDig: read the base URL from an env var.
const baseURL = process.env.E2E_BASE_URL || 'http://127.0.0.1:8080';

module.exports = defineConfig({
  testDir: '.',
  // A cold `vite dev` can take a while to serve the first page, more so with
  // `relicdig run --workers 4` on a small CI runner.
  timeout: 90_000,
  expect: { timeout: 2_000 },
  reporter: 'list',
  use: { baseURL, headless: true, serviceWorkers: 'block' },
  projects: [{ name: 'chromium', use: { browserName: 'chromium' } }],
});
