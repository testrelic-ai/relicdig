// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors
const { test, expect } = require('@playwright/test');

test.describe('coupon', () => {
  test('apply valid coupon', async ({ page }) => {
    await page.goto('/');
    await page.fill('#coupon', 'SAVE10');
    await page.click('#apply');
    await expect(page.locator('#message')).toHaveText('Coupon SAVE10 applied');
    await expect(page.locator('#total')).toHaveText('$90.00');
  });

  test('reject expired coupon', async ({ page }) => {
    await page.goto('/');
    await page.fill('#coupon', 'OLD20');
    await page.click('#apply');
    await expect(page.locator('#message')).toHaveText('Coupon expired');
  });
});
