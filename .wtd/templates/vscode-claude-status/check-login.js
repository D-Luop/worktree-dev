// Signing in from Settings: what the CLIs print, the browsers on offer, and a whole sign-in against a
// stand-in CLI. Run by build-vsix.py.
const assert = require('assert');
const fs = require('fs'), os = require('os'), path = require('path');
const l = require('./login.js');

const U = 'https://claude.ai/oauth/authorize?code=true&scope=a+b%3Ac&state=x_-1';
const said = 'Opening browser to sign in…\nIf the browser didn\'t open, visit:\n\x1b]8;;' + U + '\x07' + U + '\x1b]8;;\x07\nPaste code here if prompted > ';
assert.strictEqual(l.parse('claude', said).url, U);
assert.strictEqual(l.parse('claude', 'visit:\r\n' + U + '\r\nPaste').url, U);
assert.strictEqual(l.parse('claude', 'visit:\n' + U.slice(0, 40)).url, null, 'half a link is no link');
assert.deepStrictEqual(l.parse('codex', '1. Open \x1b[94mhttps://auth.openai.com/codex/device\x1b[0m\n2. Enter this one-time code \x1b[90m(expires in 15 minutes)\x1b[0m\n   \x1b[94mABCD-12345\x1b[0m\n'),
  { url: 'https://auth.openai.com/codex/device', code: 'ABCD-12345' });
assert.strictEqual(l.lastError("x\nCouldn't log in: That code wasn't accepted.\n"), "That code wasn't accepted.");

const state = JSON.stringify({ profile: { info_cache: { Default: { name: 'Work', user_name: 'me@work' }, 'Profile 1': { name: 'Home' } } } });
const W = 'C:/Program Files/', has = new Set([W + 'Google/Chrome/Application/chrome.exe', W + 'Mozilla Firefox/firefox.exe']);
const on = l.places({ only: true, programs: ['C:\\Program Files'], local: 'C:\\U\\Local' }, [], (f) => (f === 'C:/U/Local/Google/Chrome/User Data/Local State' ? state : ''), (f) => has.has(f));
assert.deepStrictEqual(on.map((p) => p.label), ['Chrome — Work · me@work', 'Chrome — Home', 'Chrome (incognito window)', 'Firefox', 'Firefox (private window)']);
assert.deepStrictEqual(on[1].args, ['--profile-directory=Profile 1']);
assert.deepStrictEqual(l.places(null, ['/usr/bin'], () => '', (f) => f === '/usr/bin/firefox').map((p) => [p.id, p.exe]), [['firefox', '/usr/bin/firefox'], ['firefox:private', '/usr/bin/firefox']]);
assert.deepStrictEqual(l.places(null, [], () => '', () => false), []);
assert.deepStrictEqual(l.profiles('not json'), []);

(async () => {
  if (process.platform === 'win32') return console.log('login checks ok (flow skipped: needs sh)');
  const t = fs.mkdtempSync(path.join(os.tmpdir(), 'wtd-login-')), exe = path.join(t, 'wtd');
  fs.writeFileSync(exe, '#!/bin/sh\necho "$*" > ' + t + '/args\nprintf "visit:\\n' + U.replace(/%/g, '%%') + '\\nPaste > "\nwhile read c; do case $c in\n good#1) exit 0;;\n bad#1) echo "Couldn\'t log in: not accepted" >&2; exit 1;;\n *) echo "not the full code" >&2;; esac; done\n', { mode: 0o755 });
  const seen = [], wait = async (s, n) => { for (let i = 0; i < 200; i++) { const m = seen.slice(n).find((x) => x.state === s); if (m) return m; await new Promise((r) => setTimeout(r, 20)); } throw new Error('never ' + s + ': ' + JSON.stringify(seen)); };
  let done = 0; const copied = [];
  const L = new l.Logins({ command: (p, n, peer) => [exe, (peer ? ['on', peer] : []).concat('account', 'login', p, n, '--paste')], post: (m) => seen.push(m), openDefault: () => {}, copy: (x) => copied.push(x), done: () => done++ });
  L.start('claude', 'work');
  assert.strictEqual((await wait('ready', 0)).url, U);
  assert.strictEqual(fs.readFileSync(t + '/args', 'utf8').trim(), 'account login claude work --paste');
  await L.open('claude:work', 'copy'); assert.deepStrictEqual(copied, [U]);
  let n = seen.length; L.code('claude:work', 'half');
  assert.strictEqual((await wait('ready', n)).error, 'not the full code');
  n = seen.length; L.code('claude:work', ' good\n#1 ');
  await wait('done', n); assert.strictEqual(done, 1);
  n = seen.length; L.start('claude', 'work'); await wait('ready', n); L.code('claude:work', 'bad#1');
  assert.strictEqual((await wait('failed', n)).error, 'not accepted'); assert.strictEqual(done, 1);
  n = seen.length; L.start('claude', 'work'); await wait('ready', n); n = seen.length; L.cancel('claude:work');
  await new Promise((r) => setTimeout(r, 200)); assert.strictEqual(seen.length, n, 'a cancelled sign-in says nothing');
  n = seen.length; L.start('claude', 'work', 'side'); assert.strictEqual((await wait('ready', n)).key, 'side/claude:work');
  assert.strictEqual(fs.readFileSync(t + '/args', 'utf8').trim(), 'on side account login claude work --paste');
  L.dispose(); fs.rmSync(t, { recursive: true, force: true });
  console.log('login checks ok');
})().catch((e) => { console.error(e); process.exit(1); });
