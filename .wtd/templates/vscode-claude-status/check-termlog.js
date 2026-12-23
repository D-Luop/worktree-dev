// node check-termlog.js — what the shell log keeps, and which terminals it listens to.
const assert = require('assert'), fs = require('fs'), os = require('os'), path = require('path');
const { watch, record, append, Cleaner, MAX, KEEP } = require('./termlog.js');

const clean = (...chunks) => { const c = new Cleaner(); return chunks.map((x) => c.push(x)).join('') + c.end(); };
assert.strictEqual(clean('\x1b[32mok\x1b[0m done\r\n'), 'ok done\n');
assert.strictEqual(clean('\x1b]0;title\x07\x1b]633;C\x07hi\r\n\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\\n'), 'hi\nlink\n');
assert.strictEqual(clean('a\x1b[3', '1mred\x1b', '[0m\r', '\nb'), 'ared\nb\n', 'sequences cut across chunks');
assert.strictEqual(clean('10%\r50%\r100%\r\n'), '100%\n', 'a progress bar keeps its last state');
assert.strictEqual(clean('abd\bc\n'), 'abc\n');
assert.strictEqual(clean('before\r\n\x1b[?1049hfull ', 'screen\x1b[?10', '49lafter\r\n'), 'before\nafter\n', 'full-screen programs are left out');
assert.strictEqual(clean('é ✓ │\n\n\tx\n'), 'é ✓ │\n\n\tx\n');
assert.ok(!/[\x00-\x08\x0b-\x1f\x7f]/.test(clean('\x00\x1b(B\x1b=\x1b7\x1bM\x9b\x7fx\n')));

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'termlog-')), file = path.join(dir, '.claude', 'term.log');
const read = () => fs.readFileSync(file, 'utf8');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

(async () => {
  await record(file, 'npm test', (async function* () { yield 'one\r\n'; yield 'two'; })(), Promise.resolve(1));
  await record(file, 'true', (async function* () {})(), Promise.resolve(0));
  assert.strictEqual(read(), '$ npm test\none\ntwo\n[exit 1]\n\n$ true\n\n');
  if (process.platform !== 'win32') assert.strictEqual(fs.statSync(file).mode & 0o77, 0);

  // a command that never ends is readable while it runs
  let stop; const forever = record(file, 'serve', (async function* () { yield 'listening\n'; await new Promise((r) => { stop = r; }); })(), Promise.resolve(), 10);
  await sleep(60);
  assert.ok(read().endsWith('$ serve\nlistening\n'));
  stop(); await forever;

  // capped, cut at a line
  append(file, ('x'.repeat(99) + '\n').repeat(MAX / 100));
  assert.ok(fs.statSync(file).size <= KEEP && /^x{99}\n/.test(read()));

  // only the terminals fileFor picks
  let start, end;
  const ev = (set) => (fn) => { set(fn); return { dispose() {} }; };
  watch({ window: { onDidStartTerminalShellExecution: ev((f) => { start = f; }), onDidEndTerminalShellExecution: ev((f) => { end = f; }) } }, (t) => (t.name === 'sh · a/b' ? file : null));
  fs.unlinkSync(file);
  const run = (name, value) => { const x = { commandLine: { value }, read: async function* () { yield 'out\n'; } }; start({ terminal: { name }, execution: x }); end({ execution: x, exitCode: 2 }); };
  run('zsh', 'secret'); run('sh · a/b', 'make');
  await sleep(60);
  assert.strictEqual(read(), '$ make\nout\n[exit 2]\n\n');
  watch({ window: {} }, () => file).dispose();   // an older VS Code

  // the extension records session shells only, and the setting turns it off
  const src = fs.readFileSync(path.join(__dirname, 'extension.js'), 'utf8');
  assert.ok(/get\('shellLog', true\)/.test(src));
  const props = require('./package.json').contributes.configuration.properties;
  assert.strictEqual(props['claudeStatus.shellLog'].default, true);
  fs.rmSync(dir, { recursive: true });
  console.log('termlog: ok');
})().catch((e) => { console.error(e); process.exit(1); });
