// Node checks for gitrun.js and how the Changes panel loads with it: a stand-in wsl.exe that can hang.
const assert = require('assert'), cp = require('child_process'), fs = require('fs'), os = require('os'), path = require('path'), Module = require('module');
const { script, parse, many, git } = require('./gitrun.js');

assert.deepStrictEqual(parse(Buffer.from('0 3\na\nb1 0\n0 0\n'), 3), ['a\nb', null, '']);
assert.strictEqual(parse(Buffer.from('0 3\nab'), 2), null);
assert(script([['log', "it's $x"]]).includes("git 'log' 'it'\\''s $x' "));
if (process.platform === 'win32') { console.log('gitrun: ok (no stand-in wsl.exe on Windows)'); process.exit(0); }

const t = fs.mkdtempSync(path.join(os.tmpdir(), 'wtd-gitrun-')), wt = path.join(t, 'wt'), unc = '\\\\wsl.localhost\\Ubuntu' + wt.replace(/\//g, '\\');
// like the real one it drops empty arguments. "hang" in the folder makes that many calls hang.
fs.mkdirSync(path.join(t, 'bin'));
fs.writeFileSync(path.join(t, 'bin', 'wsl.exe'), `#!/bin/bash
echo x >> ${t}/calls
a=(); for x in "$@"; do [ -n "$x" ] && a+=("$x"); done
n=$(cat ${t}/hang 2>/dev/null || echo 0); if [ "$n" -gt 0 ]; then echo $((n-1)) > ${t}/hang; exec sleep 60; fi
[ -e ${t}/down ] && exit 1
cd "\${a[3]}" && exec "\${a[@]:5}"
`, { mode: 0o755 });
process.env.PATH = path.join(t, 'bin') + ':' + process.env.PATH;
const calls = () => { try { return fs.readFileSync(t + '/calls', 'utf8').length / 2; } catch { return 0; } };

const load = Module._load, reg = () => ({ dispose() {} });
Module._load = function (n, ...a) {
  return n === 'vscode' ? { EventEmitter: class {}, Uri: {}, ViewColumn: {}, workspace: { getConfiguration: () => ({ get: (k, d) => d }) }, window: { registerWebviewViewProvider: reg } } : load.call(this, n, ...a);
};
const { ChangesPanel } = require('./changespanel.js');
require('./wslpath.js').there = () => true;   // the \\\\wsl.localhost path is only there on Windows

(async () => {
  try {
    const g = (...a) => cp.execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', '-C', wt].concat(a), { stdio: ['ignore', 'pipe', 'ignore'] });
    fs.mkdirSync(wt); g('init', '-q', '-b', 'main'); g('commit', '-q', '--allow-empty', '-m', 'one'); g('branch', 'v1'); g('checkout', '-q', '-b', 'feat/x', 'HEAD~0'); g('commit', '-q', '--allow-empty', '-m', 'two');
    fs.writeFileSync(wt + '/.claude-base', 'v1\n'); fs.writeFileSync(wt + '/n é.txt', 'x');
    const list = [['rev-parse', '--abbrev-ref', 'HEAD'], ['rev-parse', '--verify', 'nope'], ['status', '--porcelain=v1', '-z'], ['log', '--format=%s it\'s $x']];
    const want = await many(wt, list);
    assert.deepStrictEqual(want.slice(0, 2), ['feat/x\n', null]); assert.strictEqual(calls(), 0);
    assert.deepStrictEqual(await many(unc, list), want, 'the same through wsl.exe'); assert.strictEqual(calls(), 1);
    assert.strictEqual(await git(unc, ['rev-parse', 'nope']), null);

    const panel = () => { const p = new ChangesPanel({ subscriptions: [] }, { repoBase: () => '', _scanPreviews: () => [], daemon: { messages: [], wts: new Map(), request: async () => [] } }, t + '/none');
      p.out = []; p.panel = { visible: true, webview: { postMessage: (m) => p.out.push(m) } }; p.target = { slug: 'a', name: 'x', wt: unc, docs: null }; return p; };
    fs.writeFileSync(t + '/hang', '1');
    let p = panel(), n = calls(), at = Date.now(); const loading = p._loadList(); p._loadList(); p._loadList();
    await loading;
    const l = p.out.find((m) => m.type === 'list');
    assert(l && l.base === 'v1' && l.baseWhy === 'file' && l.commits.length === 1 && l.changes === 2, JSON.stringify(l));
    assert(Date.now() - at < 8000, 'a call that hangs doesn’t hold it up'); assert.strictEqual(calls() - n, 3, 'one call for everything, its second try, and the commits');
    clearTimeout(p._deb);

    // a markdown file as a preview: the working copy, a commit's version, a deleted one as it was
    fs.writeFileSync(wt + '/d é.md', '# Old\n'); g('add', 'd é.md'); g('commit', '-q', '-m', 'three'); fs.writeFileSync(wt + '/d é.md', '# New\n');
    p = panel(); const f = { path: 'd é.md', status: 'modified' }, sha = g('rev-parse', 'HEAD').toString().trim();
    const view = async (sel, x, docs) => { p.out = []; p.target.docs = docs; await p._onMsg({ cmd: 'mdView', sel, file: Object.assign({}, f, x) }); return p.out[0].html || p.out[0].note; };
    assert.strictEqual(await view(sha, { status: 'added' }), '<h1>Old</h1>'); assert.deepStrictEqual(p.out[0].diff, undefined); const CH = '<h1 class="rem">Old</h1><h1 class="new">New</h1>'; assert.strictEqual(await view('~working', {}, {}), CH); assert.deepStrictEqual(p.out[0].diff, { changed: true, added: true });
    p.target.wt = wt; assert.strictEqual(await view('~working', {}, null), CH); assert.strictEqual(await view('~working', { status: 'deleted' }, null), '<h1>Old</h1>');
    assert(/^Could not read/.test(await view('~working', { path: 'none.md' }, null)));

    fs.writeFileSync(t + '/down', ''); p = panel(); await p._loadList(); clearTimeout(p._deb);
    assert.deepStrictEqual(p.out.map((m) => m.type), ['loading'], 'no answer isn’t "no changes"');
    console.log('gitrun: ok');
  } finally { fs.rmSync(t, { recursive: true, force: true }); }
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
