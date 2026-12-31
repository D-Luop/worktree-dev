// Installing Codex on Windows and in WSL: where it is missing, what runs, and what is said when it fails.
// Run by build-vsix.py.
const assert = require('assert'), cp = require('child_process'), fs = require('fs'), os = require('os'), path = require('path');
const c = require('./codexinstall.js');

const wsl = (distro, codex, ok = true) => ({ id: 'wsl:' + distro, kind: 'wsl', distro, ok, tools: { codex } });
const names = (...a) => c.missing(...a).map((p) => p.text);
assert.deepStrictEqual(names({}, [{ kind: 'windows', ok: true, tools: {} }, wsl('Ubuntu', false)], 'win32'), ['Windows', 'WSL']);
assert.deepStrictEqual(names({ codex: 'C:\\x' }, [wsl('Ubuntu', false), wsl('Debian', false), wsl('Off', false, false)], 'win32'), ['WSL (Ubuntu)', 'WSL (Debian)']);
assert.deepStrictEqual(names({ codex: 'C:\\x' }, [wsl('Ubuntu', true)], 'win32'), []);
assert.deepStrictEqual(names({ error: 'x' }, { error: 'x' }, 'win32'), [], 'unknown is not missing');
assert.deepStrictEqual(c.command({ distro: 'My Distro' }, 'win32')[1].slice(0, 5), ['-d', 'My Distro', '--exec', 'bash', '-lc']);
assert.match(c.reason('npm error code EACCES\nnpm error syscall mkdir\nnpm error Error: EACCES: permission denied, mkdir \'/usr/lib\'\nnpm error A complete log of this run can be found in: x\n'), /^Error: EACCES: permission denied/);

if (process.platform !== 'win32') (async () => {
  const d = fs.mkdtempSync(path.join(os.tmpdir(), 'codexinstall-'));
  fs.writeFileSync(path.join(d, 'npm'), '#!/bin/sh\n[ "$1" = root ] && { echo "$ROOT"; exit; }\necho "$@" > ' + d + '/ran\n', { mode: 0o755 });
  const PATH = (first, root) => ({ PATH: first + '/usr/bin:/bin', HOME: d, ROOT: root || d + '/lib/node_modules' });
  // the distro's own script, with and without an npm there
  const fake = (env) => (exe, args, o) => cp.spawn('bash', ['--noprofile', '-c', args[args.length - 1]], Object.assign({}, o, { env }));
  const u = [{ text: 'WSL', distro: 'U' }];
  assert.deepStrictEqual(await c.install(u, 'win32', fake(PATH(d + ':'))), [{ text: 'WSL', error: null }]);
  assert.strictEqual(fs.readFileSync(d + '/ran', 'utf8').trim(), 'install -g @openai/codex');
  await c.install(u, 'win32', fake(PATH(d + ':', '/proc/no/node_modules')));
  assert.strictEqual(fs.readFileSync(d + '/ran', 'utf8').trim(), 'install -g --prefix ' + d + '/.local @openai/codex', 'root owns the usual place');
  const none = cp.spawnSync('/usr/bin/env', ['-i', 'PATH=/usr/bin:/bin', 'sh', '-c', 'command -v npm']).status !== 0;
  if (none) assert.match((await c.install(u, 'win32', fake(PATH(''))))[0].error, /npm isn't installed there/);
  assert.match((await c.install([{ text: 'x' }], 'win32', () => cp.spawn(d + '/nope')))[0].error, /ENOENT/);
  fs.rmSync(d, { recursive: true, force: true });
  console.log('codex install: ok');
})().catch((e) => { console.error(e); process.exit(1); });
