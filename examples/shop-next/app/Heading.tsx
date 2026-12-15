// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
'use client';

// Its own module, exporting only a component, so React Fast Refresh can swap
// it in place.
export function Heading() {
  return <h1>Checkout</h1>;
}
