// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors
//
// A local stand-in for an OpenAI-compatible model provider: every POST gets
// the given answer streamed back as Chat Completions chunks. Used in CI to
// build a report with suggested tests.
//   node mock-provider.cjs tests/golden/suggest-answer.json 47811
//   relicstratum suggest --provider openai-compatible --model mock-model --base-url http://127.0.0.1:47811/v1
'use strict';

const http = require('node:http');
const fs = require('node:fs');

const answer = fs.readFileSync(process.argv[2], 'utf8');
const port = Number(process.argv[3] || 47811);

http.createServer((req, res) => {
  req.resume();
  req.on('end', () => {
    res.writeHead(200, { 'content-type': 'text/event-stream', 'x-request-id': 'req_mock' });
    const chunk = (delta, finish) =>
      'data: ' + JSON.stringify({ id: 'mock', model: 'mock-model', choices: [{ index: 0, delta, finish_reason: finish }] }) + '\n\n';
    res.write(chunk({ role: 'assistant', content: '' }, null));
    for (let i = 0; i < answer.length; i += 60) res.write(chunk({ content: answer.slice(i, i + 60) }, null));
    res.write(chunk({}, 'stop'));
    res.write('data: ' + JSON.stringify({ choices: [], usage: { prompt_tokens: 6214, completion_tokens: 3087 } }) + '\n\n');
    res.end('data: [DONE]\n\n');
  });
}).listen(port, '127.0.0.1', () => console.log(`mock provider on http://127.0.0.1:${port}/v1`));
