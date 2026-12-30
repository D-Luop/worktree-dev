// Build gate: rows of another WorkTreeDev (run by build-vsix.py; exits non-zero on failure).
const assert = require('assert');
const p = require('./peers.js');

assert.deepStrictEqual(p.split('app'), { slug: 'app', peer: '' });
assert.deepStrictEqual(p.split('app@windows'), { slug: 'app', peer: 'windows' });
assert.strictEqual(p.tabName('app', 'feat/x'), 'feat/x');
assert.strictEqual(p.tabName('app', 'feat@2'), 'feat@2');
assert.notStrictEqual(p.tabName('app@windows', 'feat/x'), p.tabName('app', 'feat/x'));

const win = { peer: 'windows', platform: 'windows', path: '/mnt/c/dev/w', peer_path: 'C:\\dev\\w' };
const wsl = { peer: 'ubuntu', platform: 'wsl:Ubuntu', path: '\\\\wsl.localhost\\Ubuntu\\home\\u\\w', peer_path: '/home/u/w' };
assert.deepStrictEqual(p.shell(win, false), { shellPath: 'powershell.exe', shellArgs: ['-NoLogo'], cwd: '/mnt/c/dev/w' });
assert.deepStrictEqual(p.shell(wsl, true), { shellPath: 'wsl.exe', shellArgs: ['-d', 'Ubuntu', '--cd', '/home/u/w'] });
assert.strictEqual(p.shell({ peer: 'other', platform: 'linux', path: '/srv/w' }, false), null);
assert.strictEqual(p.shell({ platform: 'linux', path: '/home/u/w' }, false), null);
// a WSL worktree of this very daemon keeps its own shell
assert.deepStrictEqual(p.shell({ platform: 'wsl:Ubuntu', wsl_path: '/home/u/w' }, true).shellPath, 'wsl.exe');

assert.strictEqual(p.noFiles({ path: '/x' }), '');
assert.strictEqual(p.noFiles(win), '');
assert.match(p.noFiles({ peer: 'windows', path: '' }), /can’t be reached/);
assert.match(p.noFiles(Object.assign({ unreachable: true }, win)), /isn’t connected/);
assert.strictEqual(p.badge({ platform: 'linux' }), null);
assert.strictEqual(p.badge(win).text, 'Windows');
assert.match(p.badge(Object.assign({ unreachable: true }, wsl)).tip, /Not connected/);
{
  const { mergeAccounts } = require('./peers.js');
  const a = (name, email, used, ts, x) => Object.assign({ name, email, ts, five_hour: { used }, seven_day: null, nologin: false, provider: 'claude' }, x);
  const m = mergeAccounts([a('default', 'w@x', 79, 10), a('work', '', 0, 0, { nologin: true })], 'Windows',
    [{ peer: 'u', text: 'WSL', accounts: [a('default', 'me@y', 3, 9), a('work', 'w@x', 80, 20), a('old', '', 0, 0, { nologin: true })] }]);
  require('assert').deepStrictEqual(m.map((r) => [r.email, r.five_hour.used, r.nologin, r.places, r.ids.map((i) => i.peer + ':' + i.name)]), [
    ['w@x', 80, false, ['Windows', 'WSL'], [':default', 'u:work']], ['', 0, true, ['Windows'], [':work']], ['me@y', 3, false, ['WSL'], ['u:default']]]);
}
{
  const win = { id: 'windows', kind: 'windows', ok: true }, ub = { id: 'wsl:Ubuntu', kind: 'wsl', distro: 'Ubuntu', ok: false }, deb = { id: 'wsl:Debian', kind: 'wsl', distro: 'Debian', ok: true };
  const peer = { id: 'peer:ubuntu-next', kind: 'peer', peer: 'ubuntu-next', platform: 'wsl:Ubuntu', ok: true };
  const l = p.onePerDistro([win, ub, deb, peer]);
  assert.deepStrictEqual(l.map((x) => x.id), ['windows', 'wsl:Debian', 'peer:ubuntu-next']);
  assert.strictEqual(l[2].direct, ub);
  // not connected: the distro itself stays on offer
  assert.deepStrictEqual(p.onePerDistro([win, ub, Object.assign({}, peer, { ok: false })]).map((x) => x.id), ['windows', 'wsl:Ubuntu', 'peer:ubuntu-next']);
  assert.strictEqual(p.onePerDistro([win, Object.assign({}, peer, { platform: 'linux' })])[1].direct, null);
}
assert.ok(p.follows({ command: ['C:\\Windows\\System32\\wsl.exe', '-d', 'U', '--exec', '/x/wtd', 'bridge', '--start'] }));
assert.ok(!p.follows({ command: ['/mnt/c/x/wtd.exe', 'bridge', '--start'] }) && !p.follows({}));
console.log('peers: ok');
