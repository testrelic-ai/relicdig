// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicDig contributors
// Example shop backend in TypeScript, run with `tsx` (no build step).

import http, { type IncomingMessage } from 'node:http';
import { applyCoupon } from './coupons';
import { checkout, refund } from './checkout';

const PORT = Number(process.env.PORT || 4000);

async function readJson(req: IncomingMessage): Promise<any> {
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

server.listen(PORT, '127.0.0.1');
