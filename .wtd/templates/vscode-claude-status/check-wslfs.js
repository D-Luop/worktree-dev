// Node checks for wslfs.js: reading, saving and watching through a stand-in wsl.exe.
const assert = require('assert'), fs = require('fs'), os = require('os'), path = require('path'), Module = require('module');
if (process.platform === 'win32') { console.log('wslfs: ok (no stand-in wsl.exe on Windows)'); process.exit(0); }
const err = (code) => () => Object.assign(new Error(code), { code });
const uri = (o) => Object.assign({ toString() { return this.scheme + ':' + this.path; } }, o);
const vs = { FileType: { File: 1, Directory: 2 }, FileChangeType: { Changed: 1, Created: 2, Deleted: 3 }, window: { state: { focused: true } },
  FileSystemError: { FileNotFound: err('FileNotFound'), Unavailable: err('Unavailable'), NoPermissions: err('NoPermissions'), FileExists: err('FileExists') },
  Uri: { from: uri, file: (p) => uri({ scheme: 'file', path: p }) }, Disposable: class { constructor(f) { this.dispose = f; } },
  EventEmitter: class { constructor() { this.log = []; this.event = () => {}; } fire(e) { this.log.push(...e.map((x) => x.type)); } } };
const load = Module._load; Module._load = function (n, ...a) { return n === 'vscode' ? vs : load.call(this, n, ...a); };
const wsl = require('./wslpath.js'), { WslFiles, fileUri, SCHEME } = require('./wslfs.js');

const t = fs.mkdtempSync(path.join(os.tmpdir(), 'wtd-wslfs-'));
fs.mkdirSync(t + '/bin'); fs.writeFileSync(t + '/bin/wsl.exe', '#!/bin/bash\n[ "$2" = Ubuntu ] || { echo no distro >&2; exit 1; }\ncd "$4" && exec "${@:6}"\n', { mode: 0o755 });
process.env.PATH = t + '/bin:' + process.env.PATH;
(async () => {
  const f = t + "/d/a 'b' $x é.go", unc = '\\\\wsl.localhost\\Ubuntu' + f.replace(/\//g, '\\');
  const fails = (p, code) => assert.rejects(Promise.resolve().then(p), (e) => e.code === code);
  try {
    fs.mkdirSync(t + '/d/sub', { recursive: true }); fs.writeFileSync(f, 'a\0b\r\n', { mode: 0o755 });
    wsl.blocked = () => 'wsl.localhost'; const u = fileUri(unc); assert.strictEqual(u.toString(), SCHEME + ':/Ubuntu' + f);
    wsl.blocked = () => null; assert.strictEqual(fileUri(unc).scheme, 'file', 'allowed in the settings: the usual way'); assert.strictEqual(fileUri('/x').scheme, 'file');
    const p = new WslFiles(), ev = p._ev.log, read = async () => Buffer.from(await p.readFile(u)).toString(), all = { create: true, overwrite: true };
    const s = await p.stat(u); assert(s.type === 1 && s.size === 5 && Math.abs(s.mtime - Date.now()) < 60000);
    assert.strictEqual(await read(), 'a\0b\r\n');
    assert.strictEqual((await p.stat(uri({ path: '/Ubuntu' + t + '/d' }))).type, 2);
    assert.deepStrictEqual((await p.readDirectory(uri({ path: '/Ubuntu' + t + '/d' }))).sort(), [["a 'b' $x é.go", 1], ['sub', 2]]);

    const big = 'é\n'.repeat(400000); await p.writeFile(u, Buffer.from(big), all);
    assert.strictEqual(fs.readFileSync(f, 'utf8'), big); assert.strictEqual(fs.statSync(f).mode & 0o777, 0o755, 'keeps its mode');
    await p.writeFile(u, new Uint8Array(0), all); assert.strictEqual(fs.readFileSync(f, 'utf8'), '');
    const none = uri({ scheme: SCHEME, path: '/Ubuntu' + t + '/none' });
    await fails(() => p.stat(none), 'FileNotFound'); await fails(() => p.writeFile(none, Buffer.from('x'), { create: false, overwrite: true }), 'FileNotFound');
    await fails(() => p.writeFile(u, Buffer.from('x'), { create: true, overwrite: false }), 'FileExists');
    await fails(() => p.stat(uri({ path: '/Other/x' })), 'Unavailable'); await fails(() => p.delete(u), 'NoPermissions');

    ev.length = 0; const w = p.watch(u), w2 = p.watch(u);
    await p._poll(); assert.deepStrictEqual(ev, []); fs.writeFileSync(f, 'agent'); await p._poll(); assert.deepStrictEqual(ev, [1], 'an agent’s edit shows');
    fs.unlinkSync(f); await p._poll(); assert.deepStrictEqual(ev, [1, 3]);
    w.dispose(); w.dispose(); assert(p._timer); w2.dispose(); assert(!p._timer && !p._watched.size);
    console.log('wslfs: ok');
  } finally { fs.rmSync(t, { recursive: true, force: true }); }
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
