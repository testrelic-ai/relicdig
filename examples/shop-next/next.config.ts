// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
import type { NextConfig } from 'next';
import { PHASE_DEVELOPMENT_SERVER } from 'next/constants';

export default (phase: string): NextConfig => ({
  // `next dev` allows one server per distDir. `relicdig run --workers N`
  // starts one per worker (RD_WORKER is 0, 1, ...), so each gets its own
  // folder; `next build` and `next start` keep `.next`.
  distDir:
    phase === PHASE_DEVELOPMENT_SERVER && process.env.RD_WORKER
      ? `.next-w${process.env.RD_WORKER}`
      : '.next',
  // Browser source maps from `next build`, so `next start` maps back to the
  // .tsx files. SHOP_BROWSER_MAPS=off builds without them (RelicDig's test
  // for the warning it gives then).
  productionBrowserSourceMaps: process.env.SHOP_BROWSER_MAPS !== 'off',
  // `next dev` would otherwise write an AGENTS.md here, and look for upgrades.
  agentRules: false,
  experimental: { agentUpgrade: false },
});
