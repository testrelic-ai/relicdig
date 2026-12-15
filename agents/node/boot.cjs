// SPDX-License-Identifier: MIT
// Copyright (c) 2026 TestRelic AI and RelicDig contributors
//
// RelicDig Node bootloader, loaded with `NODE_OPTIONS=--require boot.cjs`.
// Opens the V8 inspector (and waits for RelicDig to switch coverage on)
// only in the process that runs the app itself, so npm/npx/tsx wrapper
// processes are skipped.
//
// Which process that is, checked in this order:
// 1. `backend[].process` (RELICDIG_NODE_PROCESS): a glob on the real path of
//    the main script. When set, nothing else is checked.
// 2. Built-in rules on that real path:
//    - Next.js: `next start` (bin/next with `start`) and the `next dev` child
//      that runs the app (server/lib/start-server.js with NEXT_PRIVATE_WORKER)
//      are measured; every other Next.js process (the `next dev` parent, build
//      workers, telemetry) is not;
//    - never: jest-worker children, the TypeScript compiler, npm, npx, pnpm,
//      yarn and corepack.
// 3. Otherwise the main script is under RELICDIG_BACKEND_ROOT, or under
//    RELICDIG_BACKEND_DIR and outside node_modules.
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const inspector = require('node:inspector');

function inside(file, folder) {
  if (!file || !folder) return false;
  const rel = path.relative(folder, file);
  return rel !== '' && !rel.startsWith('..') && !path.isAbsolute(rel);
}

function slashes(p) {
  return String(p).replace(/\\/g, '/');
}

/** A glob (`**`, `*`, `?`) as a regular expression on a `/`-separated path.
 *  A glob that does not start at the root (`/`, `C:/` or `**`) matches the
 *  end of the path, as if it started with `** /`. */
function globRegex(glob, ignoreCase) {
  let g = slashes(glob).trim();
  if (!(g.startsWith('/') || /^[A-Za-z]:\//.test(g) || g.startsWith('**'))) g = '**/' + g;
  let re = '';
  for (let i = 0; i < g.length; i++) {
    const c = g[i];
    if (c === '*' && g[i + 1] === '*') {
      if (g[i + 2] === '/') {
        re += '(?:.*/)?';
        i += 2;
      } else {
        re += '.*';
        i += 1;
      }
    } else if (c === '*') {
      re += '[^/]*';
    } else if (c === '?') {
      re += '[^/]';
    } else {
      re += c.replace(/[.+^${}()|[\]\\]/g, '\\$&');
    }
  }
  return new RegExp('^' + re + '$', ignoreCase ? 'i' : '');
}

/** Whether to open the inspector in this process. `real` is the real path of
 *  the main script, `main` the path as given (resolved), `args` the arguments
 *  after it. Returns the rule that decided, for tests. */
function decide({ main, real, args, env, root, dir, platform }) {
  if (!main) return { attach: false, rule: 'no main script' };
  const win = platform === 'win32';
  const r = slashes(real || main);
  const cmp = win ? r.toLowerCase() : r;
  const ends = (s) => cmp.endsWith(win ? s.toLowerCase() : s);
  const has = (s) => cmp.includes(win ? s.toLowerCase() : s);

  if (env.RELICDIG_NODE_PROCESS) {
    const hit = globRegex(env.RELICDIG_NODE_PROCESS, win).test(r);
    return { attach: hit, rule: 'process' };
  }

  if (ends('/next/dist/bin/next') && args[0] === 'start') return { attach: true, rule: 'next start' };
  if (ends('/next/dist/server/lib/start-server.js') && env.NEXT_PRIVATE_WORKER) {
    return { attach: true, rule: 'next dev server' };
  }
  if (has('/node_modules/next/') || has('/node_modules/@next/')) {
    return { attach: false, rule: 'other Next.js process' };
  }
  if (ends('/jest-worker/processChild.js')) return { attach: false, rule: 'jest-worker' };
  if (ends('/typescript/lib/tsc.js') || ends('/typescript/lib/_tsc.js')) {
    return { attach: false, rule: 'tsc' };
  }
  if (
    has('/node_modules/npm/') ||
    has('/node_modules/pnpm/') ||
    has('/node_modules/yarn/') ||
    has('/node_modules/corepack/') ||
    /\/\.yarn\/releases\/[^/]*$/i.test(r)
  ) {
    return { attach: false, rule: 'package manager' };
  }

  const ownRoot = root ? path.resolve(root) : '';
  const ownDir = dir ? path.resolve(dir) : '';
  const app =
    inside(main, ownRoot) || (inside(main, ownDir) && !main.split(path.sep).includes('node_modules'));
  return { attach: app, rule: app ? 'under root' : 'not the app' };
}

function realpath(file) {
  try {
    return fs.realpathSync(file);
  } catch {
    return file;
  }
}

module.exports = { decide, globRegex };

const port = Number(process.env.RELICDIG_INSPECT_PORT || 0);
if (port && !inspector.url()) {
  const host = process.env.RELICDIG_INSPECT_HOST || '127.0.0.1';
  const main = process.argv[1] ? path.resolve(process.argv[1]) : '';
  const { attach } = decide({
    main,
    real: main ? realpath(main) : '',
    args: process.argv.slice(2),
    env: process.env,
    root: process.env.RELICDIG_BACKEND_ROOT || '',
    dir: process.env.RELICDIG_BACKEND_DIR || '',
    platform: process.platform,
  });
  if (attach) {
    try {
      // Blocks until RelicDig has started precise coverage.
      inspector.open(port, host, true);
    } catch (err) {
      // Another process of the same app already holds the port: one process per backend in v1.
      process.emitWarning(`RelicDig: inspector not opened (${err && err.message})`);
    }
  }
}
