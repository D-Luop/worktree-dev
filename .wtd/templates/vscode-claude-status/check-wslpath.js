// Build gate: the WSL command lines and path translation (run by build-vsix.py; exits non-zero on failure).
const assert = require('assert');
const { fromUnc, windowsWorktree, gitCommand, wslShell, remoteUri } = require('./wslpath.js');

assert.deepStrictEqual(fromUnc('\\\\wsl.localhost\\Ubuntu\\home\\u\\w'), { distro: 'Ubuntu', linux: '/home/u/w' });
assert.deepStrictEqual(fromUnc('//wsl$/Debian/home/u/'), { distro: 'Debian', linux: '/home/u' });
assert.deepStrictEqual(fromUnc('\\\\wsl.localhost\\Ubuntu'), { distro: 'Ubuntu', linux: '/' });
assert.strictEqual(fromUnc('D:\\dev\\x'), null);
assert.strictEqual(fromUnc('\\\\server\\share\\x'), null);

assert.deepStrictEqual(gitCommand('D:\\dev\\w', ['status']), { cmd: 'git', args: ['-C', 'D:\\dev\\w', 'status'] });
assert.deepStrictEqual(gitCommand('\\\\wsl.localhost\\Ubuntu\\home\\u\\w', ['log', '-1']),
  { cmd: 'wsl.exe', args: ['-d', 'Ubuntu', '--cd', '/home/u/w', '--exec', 'git', 'log', '-1'] });

assert.deepStrictEqual(wslShell({ platform: 'wsl:Ubuntu', wsl_path: '/home/u/w' }), { shellPath: 'wsl.exe', shellArgs: ['-d', 'Ubuntu', '--cd', '/home/u/w'] });
assert.strictEqual(wslShell({ platform: 'windows', path: 'D:\\x' }), null);
assert.strictEqual(wslShell(null), null);

assert.strictEqual(remoteUri('\\\\wsl.localhost\\Ubuntu\\home\\u\\a b.rs'), 'vscode-remote://wsl+Ubuntu/home/u/a%20b.rs');
assert.strictEqual(remoteUri('D:\\x'), null);
assert.strictEqual(windowsWorktree('/home/u/w'), null);
assert.strictEqual(windowsWorktree('/mnt/c/no/such/worktree'), null);
const { home } = require('./wslpath.js');
assert.strictEqual(home('Ubuntu', 'me'), '\\\\wsl.localhost\\Ubuntu\\home\\me');
assert.strictEqual(home('Ubuntu', 'root'), '\\\\wsl.localhost\\Ubuntu\\root');
assert.strictEqual(home('Ubuntu', undefined), '\\\\wsl.localhost\\Ubuntu\\home');
const { parseDocs } = require('./wslfiles.js'), gp = require('./gitparse.js');
assert.deepStrictEqual(parseDocs('1798650929.97 30 .claude/plans/active-plan.md\0001.5 2 .claude/previews/a b.md\0'),
  { '.claude/plans/active-plan.md': { mtimeMs: 1798650929970, size: 30 }, '.claude/previews/a b.md': { mtimeMs: 1500, size: 2 } });
const fresh = gp.untrackedFromPatch(' M x\0?? new.txt\0?? big.bin\0', 'diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hi\n');
assert.deepStrictEqual(fresh.map((f) => [f.path, f.status, f.adds, !!f.tooBig]), [['new.txt', 'untracked', 1, false], ['big.bin', 'untracked', 0, true]]);
console.log('wslpath: ok');
