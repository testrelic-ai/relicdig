// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
const { test, expect } = require('@relicdig/playwright');

test.describe('checkout', () => {
  test('guest pays with card', async ({ page }) => {
    await page.goto('/');
    await page.fill('#card', '4242 4242 4242 4242');
    await page.click('#pay');
    await expect(page.locator('#message')).toHaveText(/Paid\. Order \d+/);
  });

  // Fails on purpose: the frontend reads `message` where the backend sends `error`.
  test('declined card shows error', async ({ page }) => {
    await page.goto('/');
    await page.fill('#card', '4000 0000 0000 0002');
    await page.click('#pay');
    await expect(page.locator('#message')).toHaveText('Payment failed: Card declined');
  });

  test('empty card number blocked', async ({ page }) => {
    await page.goto('/');
    await page.click('#pay');
    await expect(page.locator('#message')).toHaveText('Enter a card number');
  });
});
