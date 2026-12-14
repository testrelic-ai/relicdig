// SPDX-License-Identifier: MIT
// Copyright (c) 2026 TestRelic AI and RelicDig contributors
//
// RelicDig Node bootloader, loaded with `NODE_OPTIONS=--require boot.cjs`.
// Opens the V8 inspector (and waits for RelicDig to switch coverage on)
// only in the process that runs the app itself, so npm/npx/tsx wrapper
// processes are skipped.
'use strict';

const path = require('node:path');
const inspector = require('node:inspector');

const port = Number(process.env.RELICDIG_INSPECT_PORT || 0);
const host = process.env.RELICDIG_INSPECT_HOST || '127.0.0.1';
const root = process.env.RELICDIG_BACKEND_ROOT ? path.resolve(process.env.RELICDIG_BACKEND_ROOT) : '';
const dir = process.env.RELICDIG_BACKEND_DIR ? path.resolve(process.env.RELICDIG_BACKEND_DIR) : '';
const main = process.argv[1] ? path.resolve(process.argv[1]) : '';

function inside(file, folder) {
  if (!file || !folder) return false;
  const rel = path.relative(folder, file);
  return rel !== '' && !rel.startsWith('..') && !path.isAbsolute(rel);
}

const isApp =
  inside(main, root) ||
  (inside(main, dir) && !main.split(path.sep).includes('node_modules'));

if (port && isApp && !inspector.url()) {
  try {
    // Blocks until RelicDig has started precise coverage.
    inspector.open(port, host, true);
  } catch (err) {
    // Another process of the same app already holds the port: one process per backend in v1.
    process.emitWarning(`RelicDig: inspector not opened (${err && err.message})`);
  }
}
