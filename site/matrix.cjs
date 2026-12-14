// Writes the per-test coverage matrix on the landing page from the demo run.
//
//   node site/matrix.cjs           rewrite the block in site/public/index.html
//   node site/matrix.cjs --check   exit 1 if the page is out of date
//
// The matrix sits between the markers <!-- matrix:start --> and
// <!-- matrix:end -->. Rows are tests, columns are the run's blocks (frontend
// files first), and a column no test reached is marked as a gap. No dependencies.
'use strict';
const fs = require('fs');
const path = require('path');

const root = path.resolve(__dirname, '..');
const resultsPath = path.join(root, 'site/demo/results.json');
const pagePath = path.join(root, 'site/public/index.html');
const START = '<!-- matrix:start -->';
const END = '<!-- matrix:end -->';

const esc = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

function build(results) {
  const files = [...results.files].sort((a, b) => (a.tier === b.tier ? 0 : a.tier === 'frontend' ? -1 : 1));
  const cols = [];
  for (const f of files) for (const b of f.blocks) cols.push({ id: b.id, tier: f.tier, file: f.path.split('/').pop(), name: b.name });
  const fe = cols.filter((c) => c.tier === 'frontend').length;
  const be = cols.length - fe;
  const tests = results.tests.map((t) => {
    const ran = new Set();
    for (const v of Object.values(t.coverage || {})) for (const b of v.blocks) ran.add(b);
    return { t, ran };
  });
  const reached = new Set();
  tests.forEach(({ ran }) => ran.forEach((b) => reached.add(b)));

  // Grid columns: 1 test, then frontend blocks, a spacer, backend blocks, then the counts.
  const colOf = (i) => (i < fe ? i + 2 : i + 3);
  const groups = [];
  cols.forEach((c, i) => {
    const last = groups[groups.length - 1];
    if (last && last.file === c.file && last.tier === c.tier) last.span++;
    else groups.push({ file: c.file, tier: c.tier, start: colOf(i), span: 1 });
  });

  const gaps = cols.filter((c) => !reached.has(c.id));
  const gapsFe = gaps.filter((c) => c.tier === 'frontend').length;
  const label =
    `Per-test coverage of examples/shop-node: ${tests.length} tests by ${cols.length} code blocks, ` +
    `${fe} in the frontend and ${be} in the backend. Each square shows whether a test ran a block. ` +
    `${gaps.length} blocks, ${gapsFe} in the frontend and ${gaps.length - gapsFe} in the backend, are reached by no test.`;

  const out = [];
  out.push(`<div class="mx" role="img" aria-label="${esc(label)}">`);
  out.push(`<div class="mx-r mx-tier"><span></span><span style="grid-column: 2 / span ${fe}">Frontend</span><span style="grid-column: ${fe + 3} / span ${be}">Backend</span></div>`);
  out.push(
    '<div class="mx-r mx-files"><span></span>' +
      groups.map((g) => `<span class="mx-file" style="grid-column: ${g.start} / span ${g.span}">${esc(g.file)}</span>`).join('') +
      `<span class="mx-meta" style="grid-column: ${cols.length + 3}">fe · be · time</span></div>`,
  );
  for (const { t, ran } of tests) {
    const pass = t.status === 'passed';
    let feHit = 0;
    let beHit = 0;
    const cells = cols.map((c, i) => {
      const hit = ran.has(c.id);
      if (hit) c.tier === 'frontend' ? feHit++ : beHit++;
      const cls = hit ? ' class="h"' : reached.has(c.id) ? '' : ' class="g"';
      const state = hit ? 'ran' : reached.has(c.id) ? 'not run by this test' : 'no test reaches it';
      return `<i${cls} title="${esc(`${c.file} · ${c.name} · ${state}`)}"></i>` + (i === fe - 1 ? '<b></b>' : '');
    });
    out.push(
      `<div class="mx-r"><span class="mx-t"><span class="chip ${pass ? 'pass' : 'fail'}">${pass ? 'pass' : 'fail'}</span><span class="mx-name">${esc(t.title)}</span></span>` +
        cells.join('') +
        `<span class="mx-meta">${feHit}/${fe} · ${beHit}/${be} · ${t.duration_ms} ms</span></div>`,
    );
  }
  out.push('</div>');
  return out.join('\n');
}

const results = JSON.parse(fs.readFileSync(resultsPath, 'utf8'));
const page = fs.readFileSync(pagePath, 'utf8');
const a = page.indexOf(START);
const b = page.indexOf(END);
if (a < 0 || b < a) {
  console.error(`${pagePath}: matrix markers not found`);
  process.exit(2);
}
const next = page.slice(0, a + START.length) + '\n' + build(results) + '\n' + page.slice(b);
if (process.argv.includes('--check')) {
  if (next !== page) {
    console.error('The matrix on the landing page is out of date: run node site/matrix.cjs');
    process.exit(1);
  }
  console.log('matrix is current');
} else {
  fs.writeFileSync(pagePath, next);
  console.log(`matrix written: ${results.tests.length} tests × ${results.files.reduce((n, f) => n + f.blocks.length, 0)} blocks`);
}
