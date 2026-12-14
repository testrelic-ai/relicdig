// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
// Example shop backend: plain node:http, no dependencies.

const http = require('node:http');
const { applyCoupon } = require('./coupons');
const { checkout, refund } = require('./checkout');

const PORT = Number(process.env.PORT || 4000);

async function readJson(req) {
  let body = '';
  for await (const chunk of req) body += chunk;
  return JSON.parse(body || '{}');
}

const server = http.createServer(async (req, res) => {
  res.setHeader('content-type', 'application/json');
  try {
    if (req.method === 'POST' && req.url === '/api/coupons/apply') {
      const result = applyCoupon(await readJson(req));
      res.writeHead(result.ok ? 200 : 400);
      res.end(JSON.stringify(result.body));
      return;
    }
    if (req.method === 'POST' && req.url === '/api/checkout') {
      const result = checkout(await readJson(req));
      res.writeHead(result.status);
      res.end(JSON.stringify(result.body));
      return;
    }
    if (req.method === 'POST' && req.url === '/api/refunds') {
      const result = refund(await readJson(req));
      res.writeHead(result.status);
      res.end(JSON.stringify(result.body));
      return;
    }
    res.writeHead(404);
    res.end(JSON.stringify({ error: 'not found' }));
  } catch (err) {
    res.writeHead(400);
    res.end(JSON.stringify({ error: 'invalid request' }));
  }
});

server.listen(PORT, process.env.HOST || '127.0.0.1');

// Crash drill for RelicDig's own tests (relicdig.crash.yaml): with
// SHOP_CRASH_ONCE set to a file path, the first request kills the process,
// once per marker file. Module-level and function-free, so it adds no blocks.
if (process.env.SHOP_CRASH_ONCE && !require('node:fs').existsSync(process.env.SHOP_CRASH_ONCE)) {
  require('node:fs').writeFileSync(process.env.SHOP_CRASH_ONCE, 'crashed\n');
  server.once('request', process.kill.bind(process, process.pid, 'SIGKILL'));
}
