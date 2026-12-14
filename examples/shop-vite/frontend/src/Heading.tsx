// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors

// Its own module, exporting only a component, so React Fast Refresh can swap
// it in place (RelicDig's HMR check edits this text).
export function Heading() {
  return <h1>Checkout</h1>;
}
