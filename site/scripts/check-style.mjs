// Style check for the docs. Fails on em dashes, spaced en dashes, emoji and
// banned words. Warns on long pages. See ../STYLE.md.
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../src/content/docs', import.meta.url));

const banned = [
  'simply', 'seamless', 'seamlessly', 'powerful', 'robust', 'leverage', 'dive in',
  "it's worth noting", 'it’s worth noting', 'this page explains', 'in this section',
  'note that', 'keep in mind', 'in order to', 'allows you to', 'under the hood',
  'out of the box', 'at its core', "whether you're", 'whether you’re', 'a wide range',
  'ensure', 'utilise', 'utilize', 'streamline', 'comprehensive', 'effortless',
];
const bannedRe = new RegExp(`\\b(${banned.map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|')})\\b`, 'i');
const emojiRe = /\p{Extended_Pictographic}|️/u;

function files(dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = join(dir, e.name);
    return e.isDirectory() ? files(p) : /\.(md|mdx)$/.test(e.name) ? [p] : [];
  });
}

let failures = 0;
const fail = (f, n, msg) => {
  console.error(`${relative(process.cwd(), f)}:${n}: ${msg}`);
  failures++;
};

for (const file of files(root)) {
  const text = readFileSync(file, 'utf8');
  const lines = text.split('\n');
  let inFence = false;
  let inFront = false;
  let words = 0;
  lines.forEach((line, i) => {
    const n = i + 1;
    if (i === 0 && line.trim() === '---') inFront = true;
    else if (inFront && line.trim() === '---') inFront = false;
    if (line.trim().startsWith('```')) inFence = !inFence;
    if (line.includes('—')) fail(file, n, 'em dash');
    if (/ – /.test(line)) fail(file, n, 'en dash used between spaces');
    if (emojiRe.test(line)) fail(file, n, 'emoji');
    if (!inFence) {
      const m = line.match(bannedRe);
      if (m) fail(file, n, `banned word or phrase "${m[0]}"`);
    }
    if (!inFront && !inFence && !line.startsWith('|')) words += line.split(/\s+/).filter(Boolean).length;
  });
  const rel = relative(root, file).split(sep).join('/');
  const limit = rel === 'understand/skeleton.md' ? 500 : 300;
  if (words > limit && !rel.startsWith('reference/')) {
    console.warn(`WARNING ${rel}: ${words} words (aim for 250 or fewer)`);
  }
}

if (failures) {
  console.error(`\nStyle check failed: ${failures} problem(s).`);
  process.exit(1);
}
console.log('Style check passed.');
