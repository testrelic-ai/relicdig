// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
// Shared by browser and server code: App.tsx shows the total with it, and
// the checkout route handler writes it into the receipt.

export function formatTotal(total: number): string {
  return `$${total.toFixed(2)}`;
}
