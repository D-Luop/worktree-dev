// Node checks for syntax.js: what gets which color, and that coloring never changes the text.
const assert = require('assert'), fs = require('fs'), path = require('path');
const sx = require('./syntax.js').makeSyntax();
const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
const text = (h) => h.replace(/<[^>]*>/g, '').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&amp;/g, '&');
const has = (l, s, ...want) => { const h = sx.code(l, s); assert.strictEqual(text(h), s); for (const w of want) { const [c, t] = [w[0], w.slice(2)]; assert(h.includes('<span class="hl-' + c + '">' + esc(t) + '</span>'), l + ': ' + w + '\n' + h); } return h; };

has('proto', 'syntax = "proto3";\n// a\nmessage County {\n  optional ProvinceRef province = 4 [\n    (buf.validate.field).int32.gte = 0\n  ];\n  string uuid = 1;', 'k:syntax', 's:"proto3"', 'c:// a', 'k:message', 't:County', 'k:optional', 't:ProvinceRef', 'p:province', 'n:4', 'f:(buf.validate.field)', 't:string', 'p:uuid');
has('proto', '  rpc Get(system.v1.Req) returns (system.v1.Res);', 'k:rpc', 'f:Get', 'k:returns');
has('x/a.go', 'func Get(ctx context.Context) error {\n\tq := `SELECT\n  func` // c\n\treturn fmt.Errorf("a \\" b", nil, \'x\')', 'k:func', 'f:Get', 't:error', 's:`SELECT', 's:  func`', 'c:// c', 'k:return', 'f:Errorf', 's:"a \\" b"', 'b:nil', "s:'x'");
has('sql', "-- c\nSELECT a.type, 'it''s\n -- in' FROM t WHERE id = :id /* x\ny */ AND NVL(b, 1) IS NULL", 'c:-- c', 'k:SELECT', "s:'it''s", "s: -- in'", 'k:FROM', 'p::id', 'c:/* x', 'c:y */', 'f:NVL', 'n:1', 'b:NULL');
has('ts', 'type A = { type: string }; const s = `a\nb`; @Dec() x', 'k:type', 'p:type', 't:string', 's:`a', 's:b`', 'f:@Dec');
has('json', '{ "a": "b", "n": -1, "t": true }', 'p:"a"', 's:"b"', 'n:1', 'b:true');
has('yaml', '- name: "x" # c\n  url: http://a/#b', 'p:name', 's:"x"', 'c:# c', 'p:url');
assert(!/hl-c/.test(sx.code('yaml', 'url: http://a/#b')));
has('Makefile', 'build: # c\n\tgo test --race $(PKG) ${X} $@', 'c:# c', 't:--race', 'p:${X}', 'p:$@');
has('sh', "echo don't # c\nif [ -f x ]; then", 'c:# c', 'k:if', 'k:then');
has('py', 'def f(self):\n  """a\n  b"""\n  return None', 'k:def', 'f:f', 's:"""a', 's:  b"""', 'b:None');
has('rs', "fn f<'a>(x: &'a str) -> Option<u8> { 'x' }", 'k:fn', 't:str', 't:Option', "s:'x'");
has('html', '<a href="x">if &amp; b</a> <!-- c\nd -->', 'k:<a', 'p:href', 's:"x"', 'n:&amp;', 'c:<!-- c', 'c:d -->');
has('css', '.a:hover {\n  color: #fff; /* c */', 'p:color', 'n:#fff', 'c:/* c */');
has('toml', '[a.b]\nx = "y" # c', 't:[a.b]', 'p:x', 's:"y"', 'c:# c');
has('md', '# T\n- a `b`', 'k:# T', 's:`b`');
for (const l of ['constructor', 'x.unknown', '', null]) assert.strictEqual(sx.code(l, 'a'), null);

const rows = (s) => s.split('\n').map((l) => (l[0] === '@' ? { t: 'hunk', text: '', html: l } : { t: { '+': 'add', '-': 'del' }[l[0]] || 'ctx', text: l.slice(1), html: esc(l.slice(1)) }));
let r = sx.rows('a.go', rows('@\n in a comment\n */\n x := 1\n@\n-/* a\n+b := 2\n c := 3'));
assert(/^<span class="hl-c">/.test(r[1].html) && /hl-n/.test(r[3].html), 'a hunk that starts inside a comment');
assert(/hl-c/.test(r[5].html) && /hl-n/.test(r[6].html) && /hl-n/.test(r[7].html), 'the old side leaves the new one alone');
r = sx.rows('a.go', [{ t: 'add', text: 'x := "a<b"', html: 'x := <ins>&quot;a</ins>&lt;b&quot;' }]);
assert.strictEqual(r[0].html, 'x := <ins><span class="hl-s">&quot;a</span></ins><span class="hl-s">&lt;b&quot;</span>', 'inside changed words');

// every source file here keeps its text, quickly
const t = Date.now(); let n = 0;
for (const f of fs.readdirSync(__dirname)) if (/\.(js|html|py|sh|json|md)$/.test(f) && fs.statSync(path.join(__dirname, f)).isFile()) { const s = fs.readFileSync(path.join(__dirname, f), 'utf8'); assert(text(sx.code(f, s)) === s, f); n += s.split('\n').length; }
console.log('syntax: ok (' + n + ' lines in ' + (Date.now() - t) + ' ms)');
