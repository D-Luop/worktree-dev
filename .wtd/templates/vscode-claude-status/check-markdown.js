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
const TAG = /^<\/?(?:h[1-6]|p|ul|ol|li|strong|em|del|code|pre|br|hr|blockquote|table|thead|tbody|tr|th|td|div|span|input|a|button|ins)((?: [a-z-]+(?:="[^"<>]*")?)*)>$/;
const ATTRS = new Set(['value', 'class', 'href', 'title', 'data-file', 'data-line', 'type', 'checked', 'disabled', 'start']);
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
// ---------- what changed between two versions (mddiff.js) ----------
const { renderDiff } = require('./mddiff.js');
const diff = (a, b, ...parts) => { const d = renderDiff(a, b); for (const p of parts) assert(d.html.includes(p), JSON.stringify([a, b]) + '\n→ ' + d.html + '\nmissing ' + p); return d; };
// with the marks taken out again it is exactly the new document, and with the new parts out the old words
const VOIDS = /^<(?:br|hr|input)/;
function without(h, drop) {
  let out = '', skip = 0;
  for (const t of h.match(/<[^>]*>|[^<]+/g) || []) {
    if (skip) { if (t[0] === '<' && !VOIDS.test(t)) skip += t[1] === '/' ? -1 : 1; continue; }
    if (drop.test(t)) { if (!VOIDS.test(t)) skip = 1; continue; }
    out += t;
  }
  return out;
}
const text = (h) => h.replace(/<[^>]*>/g, '').replace(/\s+/g, '');
const sound = (a, b) => {
  const d = renderDiff(a, b), why = JSON.stringify([a, b]) + '\n→ ' + d.html;
  assert.strictEqual(text(without(d.html, /^<del class="x"|^<[^>]* class="rem\b/)), text(render(b)), why);
  assert.strictEqual(text(without(d.html, /^<ins class="x"|^<[^>]* class="new\b/)), text(render(a)), why);
  safe(d.html, a + b); return d;
};
let d = diff('# A\n\none two three\n\nsame\n\nsame\n\n## B\n\n- a b c\n- keep\n\n## C\n\nx', '# A\n\none 2 three\n\nsame\n\nsame\n\n## B\n\n- a b d\n- keep\n- more\n\n## C\n\nx',
  '<h1 class="ctx">A</h1><p class="mod">one <del class="x">two</del><ins class="x">2</ins> three</p><p class="eq">same</p>', '<div class="gap"></div><h2 class="ctx">B</h2><ul class="mod">',
  '<li class="eq"><span class="ld">keep</span></li><li class="new"><span class="ld">more</span></li>', '<h2 class="eq">C</h2><p class="eq">x</p>');
assert(d.changed && d.added);
diff('1. a\n2. b\n3. c d e', '1. a\n2. c d f', '<li class="rem" value="2">', '<li class="mod" value="2">');   // the numbers stay right with items left out
diff('|a|b|\n|-|-|\n|1|2|\n|3 x|4|', '|a|b|\n|-|-|\n|1|2|\n|3 y|4|\n|5|6|', '<thead><tr><th>a</th>', '<tr class="eq"><td>1</td>', '<tr class="mod"><td>3 <del class="x">x</del>', '<tr class="new"><td>5</td>');
diff('|a|b|\n|-|-|\n|1|2|', '|a|b|c|\n|-|-|-|\n|1|2|3|', '<div class="rem md-tw">', '<div class="new md-tw">');   // other columns: not one table
diff('- [ ] do it', '- [x] do it', '<li class="mod task done"><input type="checkbox" checked disabled>');
diff('see **bold words** here', 'see **bold thing** here', '<strong>bold </strong><strong><del class="x">words</del></strong>');
assert.deepStrictEqual([renderDiff('a\n\nb', 'a\n\nb'), renderDiff('a\n\nb', 'a')].map((x) => [x.changed, x.added]), [[false, false], [true, false]]);
const DOC = ['# T', 'Some text with `code` and a [link](a.md).', '- one two three\n- four **five** six\n  - deep item here\n- seven', '1. x y z\n2. p q r', '|h|k|\n|-|-|\n|a b|c d|\n|e f|g h|', '> quoted words here', '```js\nlet a = 1;\nlet b = 2;\n```', '---', '## U', '- [ ] task words\n- [x] done words', 'line one  \nline two ~~gone~~'];
let sd = 11; const rn = (n) => (sd = (sd * 1103515245 + 12345) % 2147483648) % n;
for (let i = 0; i < 1500; i++) {
  const w = DOC.filter(() => rn(6)).map((x) => (rn(3) ? x : x.replace(/[a-z]{3,}/g, (m) => (rn(4) ? m : ['new', '', 'other words', '<b>'][rn(4)]))));
  if (!rn(5)) w.splice(rn(w.length + 1), 0, 'Extra ' + i); sound(DOC.join('\n\n'), w.join('\n\n')); sound(w.join('\n\n'), DOC.join('\n\n'));
}
for (const e of EVIL) { sound(e, 'x ' + e); sound('- a\n- ' + e, '- a ' + e); }
{ const big = Array.from({ length: 6000 }, (_, i) => 'para ' + i + ' some words').join('\n\n'), t0 = Date.now(); renderDiff(big, big.replace(/some/g, 'other')); assert(Date.now() - t0 < 8000, 'slow: ' + (Date.now() - t0)); }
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
