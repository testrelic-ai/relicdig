// Turns docs/ into GitHub Wiki pages. Used by .github/workflows/wiki.yml.
//
//   node .github/scripts/docs-to-wiki.cjs <out dir>   write the pages
//   node .github/scripts/docs-to-wiki.cjs --check     only check that every link resolves
//
// A wiki has one flat folder of pages, linked by page name without ".md", so:
// - the main docs get short page names (Install, Configuration, ...) and lose their
//   first heading, which the wiki already shows as the page title;
// - each design decision becomes Decision-NNNN-<slug> and keeps its heading;
// - links between docs become wiki links (anchors kept and checked), links to
//   other files in the repository become links to them on GitHub, and images
//   under docs/ are linked from raw.githubusercontent.com;
// - Home, _Sidebar and _Footer are generated.
// Links inside code blocks and inline code are left alone. No dependencies.
'use strict';
const fs = require('fs');
const path = require('path');
const { execSync } = require('child_process');

const REPO = 'testrelic-ai/relicdig';
const BLOB = `https://github.com/${REPO}/blob/main/`;
const TREE = `https://github.com/${REPO}/tree/main/`;
const RAW = `https://raw.githubusercontent.com/${REPO}/main/`;
const root = path.resolve(__dirname, '..', '..');
const docsDir = path.join(root, 'docs');

// The main docs, in reading order, with their page names and one line for Home.
const MAIN = [
  ['install.md', 'Install', 'The one-line installers, release archives, uninstalling, building from source, other channels, and what your project needs for each runtime, Docker and Git sources.'],
  ['configuration.md', 'Configuration', 'relicdig.yaml in its short and full form, every field, AI-suggested tests and validation.'],
  ['commands.md', 'Commands', 'Every command and its options, the exit codes, the run folder and the HTML report.'],
  ['ci.md', 'CI-and-pull-requests', 'Gating a build, the pull request comment from relicdig publish, test selection with relicdig impact, and CI examples for GitHub, GitLab, Bitbucket and Azure.'],
  ['providers.md', 'Git-providers', 'Code from GitHub, GitLab, Bitbucket and Azure DevOps: logins, CI tokens, self-hosted servers, the clone cache and the OAuth apps.'],
  ['security.md', 'Security', 'The security controls RelicDig keeps by default, each with its code and tests, and what to know before exposing a run.'],
  ['architecture.md', 'Architecture', 'How a run works: crates, diagrams, data contracts, test selection and pull request comments, and the security model.'],
  ['status.md', 'Build-status', 'Where the v1 build stands: how each milestone was checked, what waits on the maintainers, and known limits.'],
];

const rel = (p) => path.relative(root, p).split(path.sep).join('/');
function walk(dir) {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = path.join(dir, e.name);
    return e.isDirectory() ? walk(p) : [p];
  });
}

// GitHub's heading anchors: lower case, punctuation dropped, spaces to hyphens.
// The result is only compared with link anchors; it never reaches HTML. Inline
// HTML in a heading is not supported: its anchor would not match, and --check
// would say so.
const slug = (heading) =>
  heading
    .trim()
    .toLowerCase()
    .replace(/[^\p{L}\p{M}\p{N}\p{Pc} -]/gu, '')
    .replace(/ /g, '-');

// Splits Markdown into prose and code (fenced blocks and inline code), so links are
// only rewritten in prose.
function segments(text) {
  const out = [];
  const fence = /^(```|~~~)[^\n]*\n[\s\S]*?^\1[^\n]*$/gm;
  let last = 0;
  for (const m of text.matchAll(fence)) {
    out.push(...inline(text.slice(last, m.index)));
    out.push({ code: true, text: m[0] });
    last = m.index + m[0].length;
  }
  out.push(...inline(text.slice(last)));
  return out;
}
function inline(text) {
  const out = [];
  let last = 0;
  for (const m of text.matchAll(/`+[^`\n]*?`+/g)) {
    out.push({ code: false, text: text.slice(last, m.index) });
    out.push({ code: true, text: m[0] });
    last = m.index + m[0].length;
  }
  out.push({ code: false, text: text.slice(last) });
  return out;
}

function headings(text) {
  return new Set(
    segments(text)
      .filter((s) => !s.code)
      .flatMap((s) => [...s.text.matchAll(/^#{1,6}\s+(.+?)\s*#*\s*$/gm)].map((m) => slug(m[1]))),
  );
}

const files = walk(docsDir).sort();
const mdFiles = files.filter((f) => f.endsWith('.md'));
const pages = new Map(); // repo path -> { name, src, text, strip }
for (const [file, name] of MAIN) {
  const p = path.join(docsDir, file);
  if (!fs.existsSync(p)) throw new Error(`docs/${file} is listed in MAIN but missing`);
  pages.set(rel(p), { name, src: p, strip: true });
}
for (const f of mdFiles) {
  if (pages.has(rel(f))) continue;
  const base = path.basename(f, '.md');
  const m = /^(\d{4})-(.+)$/.exec(base);
  const inDecisions = rel(path.dirname(f)) === 'docs/decisions';
  const name = inDecisions && m ? `Decision-${m[1]}-${m[2]}` : base.replace(/[^A-Za-z0-9-]+/g, '-');
  pages.set(rel(f), { name, src: f, strip: false });
}
const names = [...pages.values()].map((p) => p.name);
const dupe = names.find((n, i) => names.indexOf(n) !== i);
if (dupe) throw new Error(`two docs map to the wiki page ${dupe}`);
for (const page of pages.values()) {
  page.text = fs.readFileSync(page.src, 'utf8').replace(/\r\n/g, '\n');
  page.title = (/^# (.+)$/m.exec(page.text) || [, page.name])[1];
  page.anchors = headings(page.text);
}

const problems = [];
function rewrite(target, from) {
  if (/^(https?:|mailto:)/i.test(target)) return target;
  const [pathPart, anchor] = target.split('#');
  if (!pathPart) {
    if (anchor && !from.anchors.has(anchor)) problems.push(`${rel(from.src)}: no heading for #${anchor}`);
    return target;
  }
  const abs = path.resolve(path.dirname(from.src), decodeURI(pathPart));
  const r = rel(abs);
  if (r.startsWith('..')) {
    problems.push(`${rel(from.src)}: link outside the repository: ${target}`);
    return target;
  }
  const page = pages.get(r);
  if (page) {
    if (anchor && !page.anchors.has(anchor)) problems.push(`${rel(from.src)}: ${r} has no heading for #${anchor}`);
    return page.name + (anchor ? `#${anchor}` : '');
  }
  if (!fs.existsSync(abs)) {
    problems.push(`${rel(from.src)}: link to a missing file: ${target}`);
    return target;
  }
  const hash = anchor ? `#${anchor}` : '';
  if (fs.statSync(abs).isDirectory()) return TREE + r + hash;
  if (r.startsWith('docs/') && /\.(png|jpe?g|gif|svg|webp)$/i.test(r)) return RAW + r;
  return BLOB + r + hash;
}

function convert(page) {
  let text = page.text;
  if (page.strip) text = text.replace(/^# .+\n+/, '');
  return segments(text)
    .map((s) =>
      s.code
        ? s.text
        : s.text
            .replace(/(\]\()([^)\s]+)((?:\s+"[^"]*")?\))/g, (_, a, t, b) => a + rewrite(t, page) + b)
            .replace(/(\b(?:src|href)=")([^"]+)(")/g, (_, a, t, b) => a + rewrite(t, page) + b),
    )
    .join('');
}

let commit = process.env.GITHUB_SHA || '';
try {
  commit = commit || execSync('git rev-parse HEAD', { cwd: root, stdio: ['ignore', 'pipe', 'ignore'] }).toString().trim();
} catch {
  /* not a git checkout */
}
const short = commit.slice(0, 7);
const decisions = [...pages.values()].filter((p) => p.name.startsWith('Decision-')).sort((a, b) => a.name.localeCompare(b.name));
const mainPages = MAIN.map(([file, name, line]) => ({ page: pages.get(`docs/${file}`), name, line }));
const others = [...pages.values()].filter((p) => !p.strip && !p.name.startsWith('Decision-'));

const home = [
  'RelicDig runs your Playwright suite one test at a time and records, for every test, the frontend and backend code it ran.',
  '',
  `These pages are RelicDig's documentation, published from [\`docs/\`](${TREE}docs) in the repository on every merge to \`main\`. Start with the [README](https://github.com/${REPO}#readme) or the [website](https://testrelic-ai.github.io/relicdig/) for an overview.`,
  '',
  '## Guides',
  '',
  ...mainPages.map((m) => `- [${m.name.replace(/-/g, ' ')}](${m.name}): ${m.line}`),
  ...others.map((p) => `- [${p.title}](${p.name})`),
  '',
  '## Design decisions',
  '',
  'Choices the build spec left open, with their context and consequences.',
  '',
  ...decisions.map((p) => `- [${p.title}](${p.name})`),
  '',
].join('\n');
const sidebar = [
  '**[Home](Home)**',
  '',
  '**Guides**',
  '',
  ...mainPages.map((m) => `- [${m.name.replace(/-/g, ' ')}](${m.name})`),
  ...others.map((p) => `- [${p.title}](${p.name})`),
  '',
  '**Design decisions**',
  '',
  ...decisions.map((p) => `- [${p.name.replace(/^Decision-(\d{4})-.*/, '$1')}](${p.name})`),
  '',
  `[Repository](https://github.com/${REPO}) · [Website](https://testrelic-ai.github.io/relicdig/)`,
  '',
].join('\n');
const footer = `Generated from [\`docs/\`](${TREE}docs)${short ? ` at [\`${short}\`](https://github.com/${REPO}/commit/${commit})` : ''}. Edit the files there: changes made in the wiki are replaced on the next merge.\n`;

const out = { 'Home.md': home, '_Sidebar.md': sidebar, '_Footer.md': footer };
for (const page of pages.values()) out[`${page.name}.md`] = convert(page);
if (problems.length) {
  console.error(`Broken links in docs/:\n- ${problems.join('\n- ')}`);
  process.exit(1);
}

if (process.argv.includes('--check')) {
  console.log(`docs/ is ready for the wiki: ${pages.size} pages, every link resolves`);
} else {
  const dir = process.argv[2];
  if (!dir) {
    console.error('usage: node .github/scripts/docs-to-wiki.cjs <out dir> | --check');
    process.exit(2);
  }
  fs.mkdirSync(dir, { recursive: true });
  for (const [name, text] of Object.entries(out)) fs.writeFileSync(path.join(dir, name), text);
  console.log(`wrote ${Object.keys(out).length} wiki pages to ${dir}`);
}
