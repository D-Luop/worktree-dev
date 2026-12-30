// The markdown renderer and the plan/preview files behind it, including the Changes panel's side of them
// with a stubbed vscode. Run by build-vsix.py.
const assert = require('assert'), fs = require('fs'), os = require('os'), path = require('path'), Module = require('module');
const { render, inline } = require('./markdown.js');
const pvs = require('./previews.js');
const has = (md, ...parts) => { const h = render(md, { tasks: true, start: true }); for (const p of parts) assert(h.includes(p), JSON.stringify(md) + '\n→ ' + h + '\nmissing ' + p); return h; };
const not = (md, re) => { const h = render(md, { tasks: true }); assert(!re.test(h), JSON.stringify(md) + '\n→ ' + h); };

// ---------- blocks ----------
has('# A *b*\n\ntext\nmore', '<h1>A <em>b</em></h1>', '<p>text\nmore</p>');
has('- a\n  - b\n    - c\n- d', '<ul><li><span class="ld">a</span><ul><li><span class="ld">b</span><ul>', '</ul></li><li><span class="ld">d</span></li></ul>');
has('1. a\n   - b\n\n2. c', '<ol><li><span class="ld">a</span><ul>', '</ul></li><li><span class="ld">c</span></li></ol>');
has('3. x', '<ol start="3">');
has('- a\n\n  second\n\n  ```sh\n  ls\n    -l\n  ```\n- b', '<p>second</p>', '<pre><code>ls\n  <span class="hl-t">-l</span></code></pre></li><li>');
has('- wraps\n  onto here\nand here', '<span class="ld">wraps\nonto here\nand here</span>');
has('| a | b |\n|---|:-:|\n| `x\\|y` | **z** |\n| only |', '<th>a</th><th class="center">b</th>', '<code>x|y</code>', '<strong>z</strong>', '<td>only</td><td class="center"></td>');
has('> q\n> - [ ] t\n\nafter', '<blockquote><p>q</p><ul><li class="task">', '</blockquote><p>after</p>');
has('```\n<b>\n# no\n- [ ] no\n```', '<pre><code>&lt;b&gt;\n# no\n- [ ] no</code></pre>');
has('~~~\nopen', '<pre><code>open</code></pre>');
has('```mermaid\ngraph TD\n```', 'mermaid source', '<pre><code>graph TD</code></pre>');
has('```diff\n+a\n-b\n```', '<span class="a">+a</span>\n<span class="d">-b</span>');
has('a\n\n---\n\n* * *', '<hr><hr>');
has('a <!-- x\ny\n--> b\n- [ ] t', '<p>a</p>', 'data-line="3"');
has('`<!-- code -->` and <!-- open', '&lt;!-- code --&gt;', '&lt;!-- open');
assert.strictEqual(render(''), ''); assert.strictEqual(render('\r\n'), '');
has('# t\r\n\r\n- [x] a\r\n- [ ] b\r\n', '<h1>t</h1>', '<li class="task done"><input type="checkbox" checked data-line="2">', 'data-line="3"');
assert((render('- [ ] a\n  - [ ] b\n- [x] c', { tasks: true, start: true }).match(/class="tgl go"/g) || []).length === 1, 'Start: open top-level steps only');
assert(!/data-line|class="tgl go"/.test(render('- [ ] a')) && render('- [ ] a').includes('disabled'), 'a preview\'s boxes are read-only');

// ---------- inline ----------
has('**b** __b__ *i* _i_ ~~s~~ ***bi*** a_b_c 2*3*4 `a*b*`', '<strong>b</strong> <strong>b</strong> <em>i</em> <em>i</em> <del>s</del> <strong><em>bi</em></strong> a_b_c 2*3*4 <code>a*b*</code>');
has('**a `x` b** \\*no\\* ``a`b``', '<strong>a <code>x</code> b</strong> *no* <code>a`b</code>');
has('[s](https://e.org/a_(b)?x=1&y=2 "t") https://e.org/a_b_c, <https://e.org>.', 'href="https://e.org/a_(b)?x=1&amp;y=2"', '<a href="https://e.org/a_b_c">https://e.org/a_b_c</a>,', '>https://e.org</a>.');
has('[m](mailto:a@e.org) [f](docs/a%20b.md#L7) [g](../x.go:12)', 'href="mailto:a@e.org"', 'data-file="docs/a b.md" data-line="7"', 'data-file="../x.go" data-line="12"');
has('see pkg/a.go:40-62, `src/b.rs:7` and `c.md:1`', '<a href="#" data-file="pkg/a.go" data-line="40">pkg/a.go:40-62</a>,', 'data-file="src/b.rs" data-line="7"><code>src/b.rs:7</code></a>', 'data-file="c.md"');
not('localhost:8080 e.com:80 127.0.0.1:80 12:30 `a.b`', /<a /);
has('![shot](https://e.org/i.png)', '<a href="https://e.org/i.png"'); not('![x](https://e.org/i.png)', /<img/);

// ---------- nothing in the text becomes markup ----------
const EVIL = ['<script>alert(1)</script>', '<img src=x onerror=alert(1)>', '<svg/onload=alert(1)>', '[x](javascript:alert(1))', '[x](JaVaScRiPt:alert(1))', '[x](java\tscript:alert(1))', '[x](\u0001javascript:alert(1))',
  '[x](data:text/html,<script>)', '[x](vbscript:x)', '[x](file:///etc/passwd)', '[x](command:workbench.action.quit)', '[x](vscode://a/b)', '[x](//e.org/x)', '[x](\\\\\\\\host\\\\share)', '[x](javascript&#58;alert(1))', '[x](javascript&colon;alert(1))',
  '[x](https://e.org/"onmouseover="alert(1))', "[x](https://e.org/'onmouseover='alert(1))", '[<img src=x onerror=alert(1)>](https://e.org)', 'https://e.org/"onclick="alert(1)', '<https://e.org/"><script>x</script>',
  '`</code><script>`', '```"><script>\n</code></pre><script>\n```', '| <b onclick=x> | b |\n|---|---|\n| <script> | "x" |', '# <script>', '> <script>', '- [ ] <script>x</script>', '- [x](javascript:x)', '<!-- --><script>', '<!--> <script> -->', '\u00000\u0000<b>', '`a` \u00000\u0000 \u00009\u0000',
  '[a](b"onclick="x)', '[a](x.go:1"onclick=")', 'a"onclick="x.go:12', '**<b>**', '<details open ontoggle=x>', '<iframe src=//e.org>', '<style>*{}</style>', '</div></body>', '```mermaid\n<script>\n```', '```diff\n+<script>\n```', '1. <a href=javascript:x>'];
const TAG = /^<\/?(?:h[1-6]|p|ul|ol|li|strong|em|del|code|pre|br|hr|blockquote|table|thead|tbody|tr|th|td|div|span|input|a|button)((?: [a-z-]+(?:="[^"<>]*")?)*)>$/;
const ATTRS = new Set(['class', 'href', 'title', 'data-file', 'data-line', 'type', 'checked', 'disabled', 'start']);
function safe(h, src) {
  for (const t of h.match(/<[^>]*>?/g) || []) {
    const m = TAG.exec(t); assert(m, 'tag ' + t + ' from ' + JSON.stringify(src));
    for (const a of m[1].matchAll(/ ([a-z-]+)(?:="([^"]*)")?/g)) {
      assert(ATTRS.has(a[1]), 'attribute ' + a[1] + ' from ' + JSON.stringify(src));
      if (a[1] === 'href') assert(/^(?:https?:\/\/|mailto:|#$)/i.test(a[2]), 'href ' + a[2] + ' from ' + JSON.stringify(src));
    }
  }
  assert(!h.includes('\0') && !/undefined/.test(h), JSON.stringify(src) + ' → ' + h);
}
for (const e of EVIL) for (const w of ['', '- ', '> ', '**', 'a `']) safe(render(w + e + (w === '**' ? w : ''), { tasks: true, start: true }), w + e);
// random soup of the same pieces: always safe, always finishes
const BITS = [...EVIL, '\n', '\n\n', '  ', '    ', '`', '``', '```\n', '**', '_', '[', '](', ')', '|', '|-|-|\n', '- ', '1. ', '> ', '#', '<!--', '-->', '\\', '~~~', '\t', 'a.go:3', '"', "'", '&lt;'];
let seed = 7; const rnd = (n) => (seed = (seed * 1103515245 + 12345) % 2147483648) % n;
for (let i = 0; i < 4000; i++) { let s = ''; for (let k = rnd(14) + 1; k--;) s += BITS[rnd(BITS.length)]; safe(render(s, { tasks: true, start: true }), s); }
for (const s of ['> '.repeat(5000), '*'.repeat(20000), '['.repeat(20000), '`a'.repeat(10000), '- '.repeat(5000), '**a '.repeat(5000), Array.from({ length: 200 }, (_, i) => ' '.repeat(i * 2) + '- x').join('\n'), '|'.repeat(20000), ' '.repeat(20000) + 'x', '-'.repeat(20000) + 'x', '<!--'.repeat(5000), 'a.'.repeat(10000), '# ' + ' '.repeat(5000) + 'x', 'http://' + '('.repeat(20000)]) {
  const t = Date.now(); safe(render(s, {}), s.slice(0, 20)); assert(Date.now() - t < 1500, 'slow (' + (Date.now() - t) + ' ms): ' + s.slice(0, 20));
}
safe(inline('x'), 'x');

// ---------- files, through the Changes panel ----------
const posted = [], calls = [], T = fs.mkdtempSync(path.join(os.tmpdir(), 'wtd-md-'));
let clip = '';
const vscode = {
  ViewColumn: { Two: 2 }, Range: class { constructor(...a) { this.a = a; } }, extensions: { getExtension: () => null },
  Uri: { file: (f) => ({ scheme: 'file', fsPath: f }), parse: (s) => ({ scheme: 'x', s }) },
  env: { clipboard: { writeText: async (t) => { clip = t; } } },
  commands: { executeCommand: async (...a) => { calls.push(a); } },
  window: { registerWebviewViewProvider: () => ({ dispose() {} }), setStatusBarMessage: (m) => calls.push(['status', m]), showErrorMessage: (m) => { throw new Error(m); } },
  workspace: { onDidChangeConfiguration: () => ({}), getConfiguration: () => ({ get: (k, d) => d }) }, EventEmitter: class { fire() {} }, TreeItem: class {}, ThemeIcon: class {}, ThemeColor: class {},
};
const load = Module._load; Module._load = function (r, ...a) { return r === 'vscode' ? vscode : load.call(this, r, ...a); };
const { ChangesPanel, previewDoc } = require('./changespanel.js');
(async () => {
  // the worktree is outside the dev root, as a migrated one is
  const wt = path.join(T, 'other-root', 'api', 'feat', 'x'), staged = path.join(T, 'state', 'previews', 'api', 'feat', 'x'), pdir = path.join(wt, '.claude', 'previews');
  const put = (f, s) => { fs.mkdirSync(path.dirname(f), { recursive: true }); fs.writeFileSync(f, s); };
  let started = null;
  const cp = new ChangesPanel({ subscriptions: [] }, { _scanPreviews: () => pvs.scan(wt, staged), startPlanItem: (...a) => { started = a; } }, path.join(T, 'flag'));
  cp.panel = { visible: true, webview: { postMessage: (m) => posted.push(m) } }; cp.target = { slug: 'api', name: 'feat/x', wt };
  const last = (type) => posted.filter((m) => m.type === type).pop();
  const plan = pvs.planFile(wt);

  put(path.join(staged, 'plan.html'), 'old copy of the plan');
  await cp._onMsg({ cmd: 'preview', id: 'plan' });
  assert(last('preview').missing && !fs.existsSync(plan), 'no plan yet, and none is written');
  put(plan, '# P\r\n\r\n- [ ] one\r\n- [ ] two\r\nend');
  await cp._pollPreviews();
  assert(/data-line="3"/.test(last('preview').html), 'shows as soon as it is written');
  assert.deepStrictEqual(last('previews').items, [], 'the old HTML plan is not a preview');
  let n = posted.length; await cp._pollPreviews(); assert.strictEqual(posted.length, n, 'nothing sent while nothing changes');

  await cp._onMsg({ cmd: 'task', line: 3, checked: true, sig: last('preview').sig });
  assert.strictEqual(fs.readFileSync(plan, 'utf8'), '# P\r\n\r\n- [ ] one\r\n- [x] two\r\nend');
  assert(/checked data-line="3"/.test(last('preview').html));
  // a line edited since: refused. Another line edited since: that edit is kept
  let sig = last('preview').sig;
  put(plan, '# P\r\n\r\n- [ ] one\r\n- [x] two, reworded\r\nend');
  await cp._onMsg({ cmd: 'task', line: 3, checked: false, sig });
  assert.strictEqual(fs.readFileSync(plan, 'utf8'), '# P\r\n\r\n- [ ] one\r\n- [x] two, reworded\r\nend');
  sig = last('preview').sig; put(plan, '# P!\r\n\r\n- [ ] one\r\n- [x] two, reworded\r\nend');
  await cp._onMsg({ cmd: 'task', line: 2, checked: true, sig });
  assert.strictEqual(fs.readFileSync(plan, 'utf8'), '# P!\r\n\r\n- [x] one\r\n- [x] two, reworded\r\nend');
  for (const bad of [{ line: 0 }, { line: 99 }, { line: -1 }, { line: '2' }, { line: 2, sig: 'stale' }]) await cp._onMsg({ cmd: 'task', checked: false, sig: last('preview').sig, ...bad });
  assert.strictEqual(fs.readFileSync(plan, 'utf8'), '# P!\r\n\r\n- [x] one\r\n- [x] two, reworded\r\nend');
  put(plan, Buffer.from([0x2d, 0x20, 0x5b, 0x20, 0x5d, 0x20, 0xff])); assert.strictEqual(pvs.setTask(plan, fs.readFileSync(plan, 'utf8'), 0, true), false, 'not UTF-8: left alone');

  const raw = '# Notes\n\n<b>raw</b> & `code`\n';
  put(path.join(pdir, 'notes.md'), raw); put(path.join(pdir, 'mock.html'), '<p>m</p>'); put(path.join(pdir, 'mock.md'), 'x'); put(path.join(pdir, '.draft.md'), 'x'); put(path.join(pdir, 'hidden', 'notes.md'), 'earlier');
  put(path.join(staged, 'mock.html'), 'staged'); put(path.join(staged, 'zed.html'), '<script>1</script>');
  await cp._pollPreviews();
  assert.deepStrictEqual(last('previews').items.map((i) => i.id), ['md:mock', 'html:mock', 'md:notes', 'html:zed']);
  await cp._onMsg({ cmd: 'preview', id: 'md:notes' }); assert(last('preview').html.includes('&lt;b&gt;raw'));
  await cp._onMsg({ cmd: 'copyDoc', id: 'md:notes' }); assert.strictEqual(clip, raw, 'the source, not the page');
  cp._nonce = 'N'; await cp._onMsg({ cmd: 'preview', id: 'html:zed' });
  assert(last('preview').kind === 'html' && last('preview').html.startsWith('<script nonce=N>1') && previewDoc('<script>', 'N').includes('nonce=N'));

  await cp._onMsg({ cmd: 'hideDoc', id: 'md:notes' });
  assert.strictEqual(fs.readFileSync(path.join(pdir, 'hidden', 'notes.md'), 'utf8'), 'earlier', 'never overwritten');
  const hid = fs.readdirSync(path.join(pdir, 'hidden')).find((f) => /^notes\.\d{14}\.md$/.test(f)); assert.strictEqual(fs.readFileSync(path.join(pdir, 'hidden', hid), 'utf8'), raw);
  await cp._onMsg({ cmd: 'hideDoc', id: 'html:mock' });
  assert.deepStrictEqual(last('previews').items.map((i) => i.id), ['md:mock', 'html:zed'], 'the staged copy goes too');
  assert.strictEqual(fs.readdirSync(path.join(pdir, 'hidden')).filter((f) => /^mock/.test(f)).length, 2);
  await cp._onMsg({ cmd: 'hideDoc', id: 'plan' }); await cp._onMsg({ cmd: 'hideDoc', id: 'md:../../plans/active-plan' }); assert(fs.existsSync(plan));

  put(path.join(wt, 'src', 'a.go'), 'x'); put(path.join(T, 'other-root', 'secret.txt'), 'x'); cp._pvId = 'plan';
  await cp._onMsg({ cmd: 'openRef', id: 'plan', file: 'src/a.go', line: 12 });
  let c = calls.pop(); assert(c[0] === 'vscode.open' && c[1].fsPath === path.join(wt, 'src', 'a.go')); assert.deepStrictEqual(c[2].selection.a, [11, 0, 11, 0]);
  for (const f of ['../../../secret.txt', path.join(T, 'other-root', 'secret.txt'), 'gone.go']) { await cp._onMsg({ cmd: 'openRef', id: 'plan', file: f }); assert.strictEqual(calls.pop()[0], 'status', f); }
  await cp._onMsg({ cmd: 'startTask', title: 'Do\n it\x1b' }); assert.deepStrictEqual(started, ['api', 'feat/x', 'Do it']);

  fs.rmSync(T, { recursive: true }); console.log('markdown: ok');
})().catch((e) => { console.error(e); process.exit(1); });
