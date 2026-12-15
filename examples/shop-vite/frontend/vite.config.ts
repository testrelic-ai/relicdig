// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig({
  plugins: [react()],
  // Pre-bundle up front, so the first test never sees a dependency reload.
  optimizeDeps: { include: ['react', 'react-dom/client', 'react/jsx-dev-runtime'] },
  server: { host: '127.0.0.1' },
  // `relicdig run --workers N` starts one dev server per worker (RD_WORKER is
  // 0, 1, ...); each needs its own dependency-optimizer cache, or they rebuild
  // each other's.
  cacheDir: process.env.RD_WORKER ? `node_modules/.vite-w${process.env.RD_WORKER}` : undefined,
});
