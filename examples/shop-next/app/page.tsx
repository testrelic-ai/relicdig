// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
// The shop's only page, a Server Component: Next.js renders it on the server
// for every request and sends App, a client component, to the browser.

import { App } from './App';

// Render on every request, not once at `next build`, so Page() runs in every test.
export const dynamic = 'force-dynamic';

export default function Page() {
  return <App />;
}
