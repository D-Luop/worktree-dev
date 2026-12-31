// Sessions opened from the tray: which window takes the request, and that only one does. Run by build-vsix.py.
const assert = require('assert'), fs = require('fs'), os = require('os'), path = require('path');
const { hasFolder, take, watch } = require('./openreq.js');

const dir = path.join(fs.mkdtempSync(path.join(os.tmpdir(), 'openreq-')), 'state', 'open');
const put = (n, r) => { fs.mkdirSync(dir, { recursive: true }); fs.writeFileSync(path.join(dir, n + '.tmp'), JSON.stringify(r)); fs.renameSync(path.join(dir, n + '.tmp'), path.join(dir, n + '.json')); };
const at = () => Math.floor(Date.now() / 1000), wait = (ms) => new Promise((r) => setTimeout(r, ms));

assert(hasFolder(['/x', path.join(dir, '..')], path.dirname(dir)) && !hasFolder([dir], path.dirname(dir)) && !hasFolder([], dir));
if (process.platform === 'win32') assert(hasFolder(['c:\\Users\\A\\dev'], 'C:\\users\\a\\dev\\'));
assert.deepStrictEqual(take(dir, Date.now()), [], 'no folder yet');
put('1', { at: at(), slug: 'r', name: 'a' }); put('2', { at: at() - 300, slug: 'r', name: 'old' }); fs.writeFileSync(path.join(dir, '3.json'), '{');
assert.deepStrictEqual(take(dir, Date.now()).map((r) => r.name), ['a']);
assert.deepStrictEqual(fs.readdirSync(dir), [], 'stale and broken ones go too');

(async () => {
  const got = { dev: [], other: [] };
  put('4', { at: at(), slug: 'r', name: 'before' });
  const stops = [watch(dir, () => false, (r) => got.other.push(r.name)), watch(dir, () => true, (r) => got.dev.push(r.name)), watch(dir, () => true, (r) => got.dev.push(r.name))];
  assert.deepStrictEqual(got.dev, ['before'], 'the click that started the window');
  await wait(100); put('5', { at: at(), slug: 'r', name: 'click' });
  for (let i = 0; i < 100 && got.dev.length < 2; i++) await wait(20);
  await wait(150);
  assert.deepStrictEqual(got, { dev: ['before', 'click'], other: [] }, 'once, and never in another window');
  stops.forEach((s) => s());
  fs.rmSync(path.join(dir, '..', '..'), { recursive: true, force: true });
  console.log('open requests: ok');
})().catch((e) => { console.error(e); process.exit(1); });
