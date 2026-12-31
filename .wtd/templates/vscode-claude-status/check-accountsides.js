// Accounts on both sides: how they are put together and what signs in over there. Run by build-vsix.py.
const assert = require('assert'), cp = require('child_process');
const a = require('./accountsides.js');

const wsl = ['wsl.exe', '-d', 'My Distro', '--exec', '/home/u/n/.wtd/bin/wtd', 'bridge', '--start'];
const [exe, args] = a.login(wsl, 'claude', 'work');
assert.deepStrictEqual([exe, args.slice(0, 5)], ['wsl.exe', ['-d', 'My Distro', '--exec', 'bash', '-lc']]);
if (process.platform !== 'win32') {   // what bash makes of it
  const r = cp.execFileSync('/bin/bash', ['-c', args[5], '/bin/echo'].concat(args.slice(7)), { encoding: 'utf8' });
  assert.strictEqual(r.trim(), 'account login claude work --paste');
}
assert.strictEqual(args[6], '/home/u/n/.wtd/bin/wtd');
assert.deepStrictEqual(a.login(['/mnt/c/n/wtd.exe', 'bridge', '--start'], 'codex', 'default'), ['/mnt/c/n/wtd.exe', ['account', 'login', 'codex', 'default', '--paste']]);
assert.strictEqual(a.login(['ssh', 'box', 'wtd', 'bridge'], 'claude', 'x'), null);
assert.deepStrictEqual(a.sides([{ name: 'u', state: 'connected', command: wsl }, { name: 'off', state: 'offline', command: wsl }, { name: 's', state: 'connected', command: ['ssh', 'b', 'wtd', 'bridge'] }], () => 'WSL'), [{ peer: 'u', text: 'WSL' }]);

const l = (provider, name, email) => ({ provider, name, email, logged_in: !!email });
const c = a.cards([l('claude', 'default', 'w@x'), l('claude', 'solo', 'w@x'), l('codex', 'default', 'me@y')], { text: 'Windows' },
  [{ peer: 'u', text: 'WSL', codex: false, accounts: [l('claude', 'default', 'me@y'), l('claude', 'there', 'z@z'), l('codex', 'default', '')] }]);
assert.deepStrictEqual(c.map((x) => [x.provider, x.name, x.sides.map((s) => s.text + ':' + (s.account ? s.account.email : 'none'))]), [
  ['claude', 'default', ['Windows:w@x', 'WSL:me@y']], ['codex', 'default', ['Windows:me@y', 'WSL:']],
  ['claude', 'solo', ['Windows:w@x', 'WSL:none']], ['claude', 'there', ['Windows:none', 'WSL:z@z']]]);
assert.deepStrictEqual(c[1].sides.map((s) => s.codex), [true, false]);
assert.strictEqual(a.cards([l('claude', 'default', 'w@x')], { text: 'Windows' }, [])[0].sides.length, 1);
assert.deepStrictEqual([a.key('claude', 'work', ''), a.key('claude', 'work', 'u')], ['claude:work', 'u/claude:work']);
console.log('accounts on both sides: ok');
