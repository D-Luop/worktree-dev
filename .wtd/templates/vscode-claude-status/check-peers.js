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
console.log('peers: ok');
