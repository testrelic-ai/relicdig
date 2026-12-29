// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
import { existsSync, writeFileSync } from 'node:fs';
import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';

// Crash drill for RelicDig's own end-to-end tests: with SHOP_DEV_CRASH_ONCE
// set to a file that does not exist yet, the dev server writes it and exits
// on the browser's first request for the app's entry module (never on the
// readiness check, which only loads the page). Off unless the variable is set.
function crashDrill(): Plugin {
  const marker = process.env.SHOP_DEV_CRASH_ONCE;
  return {
    name: 'shop-crash-drill',
    configureServer(server) {
      if (!marker) return;
      server.middlewares.use((req, _res, next) => {
        if (req.url?.startsWith('/src/main.tsx') && !existsSync(marker)) {
          writeFileSync(marker, 'crashed\n');
          process.exit(1);
        }
        next();
      });
    },
  };
}

export default defineConfig({
  plugins: [crashDrill(), react()],
  // Pre-bundle up front, so the first test never sees a dependency reload.
  optimizeDeps: { include: ['react', 'react-dom/client', 'react/jsx-dev-runtime'] },
  server: { host: '127.0.0.1' },
});
