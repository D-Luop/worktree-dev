// Syntax colors for the Changes panel: diffs, and code blocks in the plan and previews. Works line by line
// and remembers what is open (a block comment, a raw string). Injected into the page with toString(), so
// everything it needs is inside.
function makeSyntax() {
  const set = (s) => new Set(s.split(' '));
  const C = { lc: ['//'], bc: ['/*', '*/'], q: '"\'' };
  const lang = {
    go: { ...C, raw: ['`'], kw: set('break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var'), lit: set('nil true false iota'), ty: set('string bool byte rune error any int int8 int16 int32 int64 uint uint8 uint16 uint32 uint64 uintptr float32 float64 complex64 complex128') },
    js: { ...C, raw: ['`'], at: true, prop: true, kw: set('const let var function return if else for while do switch case break continue new class extends implements import export from default async await try catch finally throw typeof instanceof in of yield delete interface type enum namespace declare abstract public private protected readonly static get set as satisfies keyof void'), lit: set('null undefined true false this super NaN'), ty: set('string number boolean any never unknown object symbol bigint') },
    proto: { ...C, opt: true, kw: set('syntax edition package import option message enum service rpc returns stream repeated optional required reserved oneof map extend extensions to max weak public'), lit: set('true false'), ty: set('string bool bytes int32 int64 uint32 uint64 sint32 sint64 fixed32 fixed64 sfixed32 sfixed64 float double') },
    json: { ...C, q: '"', key: 'quoted', plain: true, kw: set(''), lit: set('true false null') },
    yaml: { lc: ['#'], q: '"\'', key: 'yaml', plain: true, kw: set(''), lit: set('true false null yes no on off') },
    toml: { lc: ['#', ';'], q: '"\'', key: 'ini', plain: true, kw: set(''), lit: set('true false') },
    sh: { lc: ['#'], q: '"\'', multi: '"\'', sh: true, plain: true, kw: set('if then else elif fi for in do done case esac while until function return export local readonly set unset shift trap exec eval source exit break continue FROM RUN COPY ADD CMD ENTRYPOINT ENV ARG WORKDIR EXPOSE USER VOLUME LABEL HEALTHCHECK SHELL AS ifeq ifneq ifdef ifndef endif include define endef'), lit: set('true false') },
    ps: { lc: ['#'], bc: ['<#', '#>'], q: '"\'', esc: '`', sh: true, ci: true, plain: true, kw: set('if else elseif foreach for while do switch function param return try catch finally throw in begin process end break continue filter exit using class'), lit: set('') },
    sql: { lc: ['--'], bc: ['/*', '*/'], q: '\'"', esc: '', multi: "'", ci: true, plain: true, kw: set('select from where and or not in is as join left right inner outer full cross on group by order having insert into values update set delete merge using when matched then case else elsif if end begin declare exists union all distinct with create replace alter drop table view index sequence trigger procedure function package body return returning loop for while exit cursor open fetch close bulk collect limit forall exception raise others pragma type record of rowtype constant out nocopy default like between asc desc nulls first last rownum over partition connect start prior level grant commit rollback savepoint execute immediate constraint primary foreign key references unique check add modify column comment to before after each row instead offset rows only next escape any some minus intersect authid definer current_user deterministic pipelined result_cache'), lit: set('null true false'), ty: set('varchar2 varchar nvarchar2 number date timestamp clob blob nclob char nchar raw long integer pls_integer binary_integer boolean float int interval xmltype sys_refcursor') },
    py: { lc: ['#'], q: '"\'', raw: ['"""', "'''"], at: true, kw: set('and as assert async await break class continue def del elif else except finally for from global if import in is lambda match case nonlocal not or pass raise return try while with yield'), lit: set('None True False self cls'), ty: set('str int float bool list dict set tuple bytes object') },
    rs: { ...C, q: '"', life: true, kw: set('as async await break const continue crate dyn else enum extern fn for if impl in let loop match mod move mut pub ref return static struct super trait type unsafe use where while'), lit: set('true false self Self None Some Ok Err'), ty: set('i8 i16 i32 i64 i128 isize u8 u16 u32 u64 u128 usize f32 f64 bool char str') },
    c: { ...C, at: true, kw: set('abstract as async await base break case catch class const continue default defer delegate do else enum event explicit extends extern final finally for foreach fun func get goto if implements import in inline instanceof interface internal is let lock namespace new object open operator out override package params private protected public readonly ref return sealed set sizeof static struct super switch synchronized template throw throws trait try typedef typename union using val var virtual volatile when where while with yield echo function guard protocol extension'), lit: set('true false null nil nullptr this self'), ty: set('void int long short char byte float double bool boolean string String unsigned signed auto size_t decimal object dynamic') },
    css: { lc: [], bc: ['/*', '*/'], q: '"\'', css: true, plain: true, kw: set(''), lit: set('') },
    scss: { lc: ['//'], bc: ['/*', '*/'], q: '"\'', css: true, plain: true, kw: set(''), lit: set('') },
    xml: { xml: true, bc: ['<!--', '-->'] },
    md: { md: true, bc: ['<!--', '-->'] },
  };
  const by = {};
  const add = (l, names) => names.split(' ').forEach((n) => { by[n] = lang[l]; });
  add('go', 'go golang'); add('js', 'js jsx ts tsx mjs cjs mts cts javascript typescript'); add('proto', 'proto protobuf');
  add('json', 'json jsonc json5 webmanifest'); add('yaml', 'yaml yml'); add('toml', 'toml ini cfg conf properties editorconfig gitconfig');
  add('sh', 'sh bash zsh shell console mk make makefile dockerfile env'); add('ps', 'ps1 psm1 psd1 powershell pwsh');
  add('sql', 'sql pls pkb pks plb pck prc fnc trg vw plsql'); add('py', 'py pyi python'); add('rs', 'rs rust');
  add('c', 'c h cc cpp hpp cs java kt kts scala swift dart groovy gradle php'); add('css', 'css'); add('scss', 'scss less');
  add('xml', 'xml html htm svg xsd xsl vue csproj props targets'); add('md', 'md markdown');
  const own = (k) => (Object.prototype.hasOwnProperty.call(by, k) ? by[k] : null);
  // a path (its extension, or a name like Makefile) or a language's name
  const find = (p) => { const b = String(p || '').split('/').pop().toLowerCase(); return own(b) || (/^(dockerfile|makefile)\./.test(b) ? lang.sh : own(b.slice(b.lastIndexOf('.') + 1))); };

  const WORD = /[A-Za-z_$][\w$]*/y, NUM = /(?:0[xX][\da-fA-F_]+|0[bB][01_]+|\d[\d_]*(?:\.\d+)?(?:[eE][+-]?\d+)?)[A-Za-z%]*/y;
  const at = (re, s, i) => { re.lastIndex = i; const m = re.exec(s); return m && m[0]; };

  // one side of one hunk: feed it the lines in order → [[length, class]], covering the line
  function reader(l) {
    let open = null;   // { end, cls, esc }: what a line above left open
    return (s) => {
      const out = [], put = (n, c) => { if (n > 0) { const p = out[out.length - 1]; if (p && p[1] === c) p[0] += n; else out.push([n, c]); } };
      if (s.length > 2000) { put(s.length, ''); return out; }   // minified
      let i = 0;
      const until = (o, from) => {   // to the end of what's open; → where it stops
        let j = from;
        while (j < s.length) { if (o.esc && s[j] === o.esc) { j += 2; continue; } if (s.startsWith(o.end, j)) { open = null; return j + o.end.length; } j++; }
        open = o; return s.length;
      };
      const block = (o, skip) => { const e = until(o, i + skip); put(e - i, o.cls); i = e; };
      if (open) block(open, 0);
      if (l.md) {
        if (i === 0) {
          if (/^\s*(```|~~~)/.test(s)) { put(s.length, 's'); return out; }
          if (/^#{1,6}\s/.test(s)) { put(s.length, 'k'); return out; }
          const m = /^\s*(?:[-*+]|\d+\.)\s/.exec(s); if (m) { put(m[0].length, 'k'); i = m[0].length; }
        }
        while (i < s.length) {
          if (s.startsWith('<!--', i)) { block({ end: '-->', cls: 'c' }, 4); continue; }
          const m = at(/`[^`]+`|\*\*[^*]+\*\*/y, s, i); if (m) { put(m.length, m[0] === '`' ? 's' : 't'); i += m.length; continue; }
          put(1, ''); i++;
        }
        return out;
      }
      if (l.xml) {
        while (i < s.length) {
          if (s.startsWith('<!--', i)) { block({ end: '-->', cls: 'c' }, 4); continue; }
          let m = at(/<[\/?!]?[A-Za-z][\w:.-]*|\/?>|\?>/y, s, i); if (m) { put(m.length, 'k'); i += m.length; continue; }
          m = at(/[@:#\w.-]+(?==["'])/y, s, i); if (m) { put(m.length, 'p'); i += m.length; continue; }
          if (s[i - 1] === '=' && (m = at(/"[^"]*"?|'[^']*'?/y, s, i))) { put(m.length, 's'); i += m.length; continue; }
          m = at(/&#?\w+;/y, s, i); if (m) { put(m.length, 'n'); i += m.length; continue; }
          m = at(/[\w-]+/y, s, i) || s[i]; put(m.length, ''); i += m.length;
        }
        return out;
      }
      if (i === 0) {   // keys
        let m = null;
        if (l.key === 'yaml') m = /^(\s*(?:- +)*)([\w.\-\/$]+|"[^"]*"|'[^']*')(?=\s*:(?:\s|$))/.exec(s);
        else if (l.key === 'ini') { if (/^\s*\[.*\]\s*(#.*)?$/.test(s)) { const e = s.lastIndexOf(']') + 1; put(e, 't'); i = e; } else m = /^(\s*)([\w.\-"]+)(?=\s*=)/.exec(s); }
        else if (l.css) m = /^(\s*)([\w-]+)(?=\s*:(?!.*\{))/.exec(s);
        if (m) { put(m[1].length, ''); put(m[2].length, 'p'); i = m[0].length; }
      }
      while (i < s.length) {
        const c = s[i], prev = s[i - 1] || '';
        if (l.bc && s.startsWith(l.bc[0], i)) { block({ end: l.bc[1], cls: 'c' }, l.bc[0].length); continue; }
        const lc = l.lc.find((x) => s.startsWith(x, i));
        if (lc && ((lc !== '#' && lc !== ';') || i === 0 || /\s/.test(prev)) && !(l.key === 'ini' && lc === ';' && s.slice(0, i).trim())) { put(s.length - i, 'c'); break; }
        const raw = l.raw && l.raw.find((x) => s.startsWith(x, i));
        if (raw) { block({ end: raw, cls: 's', esc: l === lang.go ? '' : '\\' }, raw.length); continue; }
        if (l.life && c === "'") { const m = at(/'(?:\\.[^']*|[^\\'])'/y, s, i); put(m ? m.length : 1, m ? 's' : ''); i += m ? m.length : 1; continue; }
        if (l.q.includes(c) && !((l.sh || l.plain) && c === "'" && /\w/.test(prev) && l !== lang.sql)) {
          const esc = 'esc' in l ? l.esc : l.sh && c === "'" ? '' : '\\', o = { end: c, cls: 's', esc };
          const from = i, e = until(o, i + 1), quoted = l.key === 'quoted' && !open && /^\s*:/.test(s.slice(e));
          if (open && !(l.multi && l.multi.includes(c))) open = null;   // not closed on its line: the next one starts fresh
          put(e - from, quoted ? 'p' : 's'); i = e; continue;
        }
        let m;
        if (/\d/.test(c) && !/[\w$]/.test(prev) && (m = at(NUM, s, i))) { put(m.length, 'n'); i += m.length; continue; }
        if (l.sh && (m = at(/\$(?:\{[^}]*\}|\([\w@<^*+?]\)|[\w:]+|[@*#?$!<^])/y, s, i))) { put(m.length, 'p'); i += m.length; continue; }
        if (l.sh && /\s/.test(prev || ' ') && (m = at(/--?[A-Za-z][\w-]*/y, s, i))) { put(m.length, 't'); i += m.length; continue; }
        if (l === lang.sql && /[:&]/.test(c) && (m = at(/[:&]\w+/y, s, i))) { put(m.length, 'p'); i += m.length; continue; }
        if (l.opt && (m = at(/\(\.?\w+(?:\.\w+)+\)/y, s, i)) && !/\b(?:rpc|returns)\b/.test(s)) { put(m.length, 'f'); i += m.length; continue; }
        if (l.at && c === '@' && (m = at(/@[A-Za-z_][\w.]*/y, s, i))) { put(m.length, 'f'); i += m.length; continue; }
        if (l.css && (m = at(/#[\da-fA-F]{3,8}\b(?=[^{]*$)|@[\w-]+|\$[\w-]+|--[\w-]+/y, s, i))) { put(m.length, m[0] === '#' ? 'n' : m[0] === '@' ? 'k' : 'p'); i += m.length; continue; }
        if (l.css && (m = at(/[.#]?[A-Za-z][\w-]*/y, s, i))) { put(m.length, /\{\s*$|,\s*$/.test(s) && !/:.*;/.test(s) ? 't' : s[i + m.length] === '(' ? 'f' : ''); i += m.length; continue; }
        if ((m = at(WORD, s, i))) {
          const k = l.ci ? m.toLowerCase() : m, after = s.slice(i + m.length, i + m.length + 20), member = prev === '.' && s[i - 2] !== '.';
          let cls = '';
          if (member && !l.ci) cls = /^\s*\(/.test(after) ? 'f' : '';
          else if (l.lit.has(k)) cls = 'b';
          else if (l.prop && /^\??:/.test(after) && !/\?|\bcase\b/.test(s.slice(0, i))) cls = 'p';   // before keywords: `type: x`
          else if (l === lang.proto && /^\s*=\s*\d/.test(after)) cls = 'p';
          else if (l.kw.has(k) && !(l.sh && prev === '-')) cls = 'k';
          else if (l.ty && l.ty.has(k)) cls = 't';
          else if (/^!?\s*\(/.test(after) && !l.sh) cls = 'f';
          else if (!l.plain && /^[A-Z]/.test(m)) cls = 't';
          put(m.length, cls); i += m.length; continue;
        }
        put(1, ''); i++;
      }
      return out;
    };
  }

  // does a hunk start inside a block comment? Its first comment marker is then a closing one.
  function startsInside(l, lines) {
    if (!l.bc) return false;
    for (const s of lines) {
      const a = s.indexOf(l.bc[0]), z = s.indexOf(l.bc[1]);
      if (a < 0 && z < 0) continue;
      return z >= 0 && (a < 0 || z < a) && !/["'`]/.test(s.slice(0, z));
    }
    return false;
  }
  function start(l, lines) { const r = reader(l); if (startsInside(l, lines)) r(l.bc[0]); return r; }

  const escape = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
  // puts the colors into a line's escaped html, which can already hold <ins>/<del> marks
  function paint(html, parts) {
    let out = '', k = 0, left = parts.length ? parts[0][0] : 0, on = false;
    const close = () => { if (on) { out += '</span>'; on = false; } };
    for (const m of html.match(/<[^>]*>|&[#\w]+;|[^]/g) || []) {
      if (m[0] === '<') { close(); out += m; continue; }
      if (!left && k < parts.length - 1) { close(); left = parts[++k][0]; }
      if (!on && parts[k] && parts[k][1]) { out += '<span class="hl-' + parts[k][1] + '">'; on = true; }
      out += m; left--;
    }
    close();
    return out;
  }

  // colors a diff's rows in place: { t: 'hunk'|'ctx'|'add'|'del'|'eof', text, html }
  function rows(path, list) {
    const l = find(path); if (!l) return list;
    for (let i = 0; i < list.length;) {
      let j = i; while (j < list.length && (j === i || list[j].t !== 'hunk')) j++;
      const hunk = list.slice(i, j).filter((r) => r.t === 'ctx' || r.t === 'add' || r.t === 'del'); i = j;
      const old = start(l, hunk.filter((r) => r.t !== 'add').map((r) => r.text)), now = start(l, hunk.filter((r) => r.t !== 'del').map((r) => r.text));
      for (const r of hunk) {
        const a = r.t !== 'add' ? old(r.text) : null, b = r.t !== 'del' ? now(r.text) : null;
        r.html = paint(r.html, b || a);
      }
    }
    return list;
  }
  // a code block → html, or null for a language it doesn't know
  function code(name, text) {
    const l = find(name); if (!l) return null;
    const r = reader(l); return text.split('\n').map((s) => paint(escape(s), r(s))).join('\n');
  }
  return { rows, code, known: (p) => !!find(p) };
}
module.exports = { makeSyntax };
