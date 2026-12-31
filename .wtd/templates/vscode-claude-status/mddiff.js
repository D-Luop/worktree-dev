// What changed between two versions of a markdown file, marked in the rendered document (the Changes panel's
// preview). Works on the HTML markdown.js makes, so it only ever moves around tags that are already safe.
//
// Classes: `new` / `rem` / `mod` an added, removed or edited block, list item or table row; `eq` one without
// changes; `ctx` a heading above a change; <ins class="x"> / <del class="x"> the words. The page hides and
// colors by these. <div class="gap"> stands where unchanged blocks are left out.

const { render } = require('./markdown.js');

const VOID = new Set(['br', 'hr', 'input']);
const LEAF = new Set(['p', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'td', 'th', 'span', 'code']);
const MAX_CELLS = 4e6;   // of the comparison table; past it the middle part counts as rewritten
const LOOK = 50;         // blocks looked through for the old version of an edited one

// '<p class="a">x</p>' → { tag, open, kids, html }; text and void tags are { tag: '', html }
function parse(html) {
  const root = { tag: 'root', open: '', kids: [] }, stack = [root];
  for (const t of html.match(/<[^>]*>|[^<]+/g) || []) {
    const top = stack[stack.length - 1], m = /^<(\/?)([a-z0-9]+)/.exec(t);
    if (!m || VOID.has(m[2])) top.kids.push({ tag: '', html: t, kids: [] });
    else if (m[1]) { stack.pop(); top.html = top.open + top.kids.map((k) => k.html).join('') + '</' + top.tag + '>'; }
    else { const n = { tag: m[2], open: t, kids: [], html: '' }; top.kids.push(n); stack.push(n); }
  }
  return root;
}

// longest common subsequence of two string lists → [[i, j], …]
function common(a, b) {
  const out = [];
  let s = 0, ea = a.length, eb = b.length;
  while (s < ea && s < eb && a[s] === b[s]) { out.push([s, s]); s++; }
  const tail = [];
  while (ea > s && eb > s && a[ea - 1] === b[eb - 1]) tail.push([--ea, --eb]);
  const n = ea - s, m = eb - s;
  if (n && m && n * m <= MAX_CELLS) {
    const w = m + 1, d = new Uint32Array((n + 1) * w);
    for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--)
      d[i * w + j] = a[s + i] === b[s + j] ? d[(i + 1) * w + j + 1] + 1 : Math.max(d[(i + 1) * w + j], d[i * w + j + 1]);
    for (let i = 0, j = 0; i < n && j < m;) {
      if (a[s + i] === b[s + j]) out.push([s + i++, s + j++]);
      else if (d[(i + 1) * w + j] >= d[i * w + j + 1]) i++; else j++;
    }
  }
  return out.concat(tail.reverse());
}

const words = (n) => n.words || (n.words = n.html.replace(/<[^>]*>/g, ' ').match(/[\p{L}\p{N}_]+/gu) || []);
function alike(a, b) {
  const x = words(a), y = words(b);
  if (!x.length || !y.length) return x.length === y.length ? 1 : 0;
  const left = new Map(); for (const w of x) left.set(w, (left.get(w) || 0) + 1);
  let same = 0; for (const w of y) { const c = left.get(w); if (c) { same++; left.set(w, c - 1); } }
  return 2 * same / (x.length + y.length);
}
const columns = (n) => (n.tag === 'tr' ? n.kids.length : (/<tr>.*?<\/tr>/s.exec(n.html) || [''])[0].split(/<t[hd]\b/).length - 1);
function sameThing(a, b) {
  if (a.tag !== b.tag) return false;
  if (!a.tag) return a.html.slice(0, 6) === b.html.slice(0, 6);
  if ((a.tag === 'tr' || a.html.includes('<table>') || b.html.includes('<table>')) && a.tag !== 'li' && columns(a) !== columns(b)) return false;
  if (/^(?:thead|tbody|table|code)$/.test(a.tag) || (a.tag === 'span' && a.open === b.open) || a.tag === 'td' || a.tag === 'th') return true;
  if (a.tag === 'div' && a.open === b.open && /class="tx"/.test(a.open)) return true;
  return alike(a, b) >= (/^(?:ul|ol|div|blockquote)$/.test(a.tag) ? 0.15 : 0.4);
}

// two child lists → [{ a, b }] in reading order: both the same, both but edited, or only one of them
function align(A, B) {
  const out = []; let i = 0, j = 0;
  const between = (ei, ej) => {
    const from = out.length;
    for (; j < ej; j++) {
      const end = Math.min(ei, i + LOOK); let k = i; while (k < end && !sameThing(A[k], B[j])) k++;
      if (k < end) { while (i < k) out.push({ a: A[i++] }); out.push({ a: A[i++], b: B[j] }); } else out.push({ b: B[j] });
    }
    while (i < ei) out.push({ a: A[i++] });
    // what was replaced comes before what replaced it
    for (let k = from, run = []; k <= out.length; k++) {
      if (k < out.length && !(out[k].a && out[k].b)) { run.push(out[k]); continue; }
      out.splice(k - run.length, run.length, ...run.filter((r) => r.a), ...run.filter((r) => r.b)); run = [];
    }
  };
  for (const [x, y] of common(A.map((n) => n.html), B.map((n) => n.html))) { between(x, y); out.push({ a: A[i++], b: B[j++], eq: true }); }
  between(A.length, B.length);
  return out;
}

const withClass = (open, c) => (/ class="/.test(open) ? open.replace(/ class="/, ' class="' + c + ' ') : open.replace(/^<[a-z0-9]+/, '$& class="' + c + '"'));
function marked(n, c) {
  if (n.tag) return withClass(n.open, c) + n.html.slice(n.open.length);
  return /^<(?:hr|input)/.test(n.html) ? withClass(n.html, c) : n.html;
}

// ---------- words ----------
// the text of a paragraph in pieces, each with the tags around it
function pieces(n, around, out) {
  for (const k of n.kids) {
    if (k.tag) pieces(k, around.concat(k), out);
    else for (const t of k.html[0] === '<' ? [k.html] : k.html.match(/&[^;\s]+;|[\p{L}\p{N}_]+|\s+|[^]/gu)) out.push({ t, around, key: around.map((x) => x.open).join('') + '\n' + t });
  }
  return out;
}
function wordsOf(a, b) {
  const A = pieces(a, [], []), B = pieces(b, [], []), all = []; let i = 0, j = 0;
  const until = (x, y) => { while (i < x) all.push(['del', A[i++]]); while (j < y) all.push(['ins', B[j++]]); };
  for (const [x, y] of common(A.map((p) => p.key), B.map((p) => p.key))) { until(x, y); all.push(['', B[j++]]); i++; }
  until(A.length, B.length);
  // one changed phrase rather than single words: a lone space between two changes belongs to them
  const seq = [];
  for (let k = 0; k < all.length;) {
    if (!all[k][0]) { seq.push(all[k++]); continue; }
    const del = [], ins = [];
    for (; k < all.length; k++) {
      const [c, p] = all[k];
      if (c === 'del') del.push(p); else if (c === 'ins') ins.push(p);
      else if (/^[ \n]+$/.test(p.t) && k + 1 < all.length && all[k + 1][0]) { del.push(p); ins.push(p); } else break;
    }
    if (del.some((p) => p.t.trim())) for (const p of del) seq.push(['del', p]);
    for (const p of ins) seq.push(['ins', p]);
  }
  let h = '';
  for (let k = 0; k < seq.length;) {
    const [c, p] = seq[k]; let t = '';
    const same = (q) => q[0] === c && q[1].around.length === p.around.length && q[1].around.every((x, d) => x === p.around[d] || (x.open === p.around[d].open && !c));
    for (; k < seq.length && same(seq[k]); k++) t += seq[k][1].t;
    h += p.around.map((x) => x.open).join('') + (c ? '<' + c + ' class="x">' + t + '</' + c + '>' : t) + p.around.slice().reverse().map((x) => '</' + x.tag + '>').join('');
  }
  return h;
}

// ---------- blocks ----------
const isUnit = (parent, k) => parent.tag === 'root' || parent.tag === 'blockquote' || k.tag === 'li' || (k.tag === 'tr' && parent.tag === 'tbody');
const numbered = (n, at) => (at && n.tag === 'li' ? { ...n, open: n.open.replace('<li', '<li value="' + at + '"'), html: n.html.replace('<li', '<li value="' + at + '"') } : n);
const first = (n) => (n.tag === 'ol' ? +(/ start="(\d+)"/.exec(n.open) || [0, 1])[1] : 0);

function kidsOf(a, b) {
  // items left out or struck through must not change the numbers of the others
  let na = first(a), nb = first(b);
  return align(a.kids, b.kids).map((r) => {
    const x = r.a && numbered(r.a, na && na++), y = r.b && numbered(r.b, nb && nb++), unit = isUnit(b, r.b || r.a);
    if (r.eq) return { c: 'eq', tag: y.tag, html: unit ? marked(y, 'eq') : y.html };
    if (!y) return { c: 'rem', tag: x.tag, html: /^<input/.test(x.html) ? '' : marked(x, 'rem') };
    if (!x) return { c: 'new', tag: y.tag, html: marked(y, 'new') };
    if (!y.tag) return { c: 'mod', tag: '', html: y.html };
    const inner = LEAF.has(y.tag) || /md-note/.test(y.open) ? wordsOf(x, y) : kidsOf(x, y).map((k) => k.html).join('');
    return { c: 'mod', tag: y.tag, html: (unit ? withClass(y.open, 'mod') : y.open) + inner + '</' + y.tag + '>' };
  });
}

// → { html, changed: anything to see, added: something besides removals }
function renderDiff(before, after) {
  const rows = kidsOf(parse(render(before)), parse(render(after)));
  // the headings a change sits under stay with it
  let open = [];
  for (const r of rows) {
    const h = /^h([1-6])$/.exec(r.tag);
    if (h && r.c !== 'rem') open = open.filter((o) => o.level < +h[1]);
    if (r.c !== 'eq') for (const o of open) if (o.r.c === 'eq') { o.r.c = 'ctx'; o.r.html = o.r.html.replace('class="eq', 'class="ctx'); }
    if (h && r.c !== 'rem') open.push({ level: +h[1], r });
  }
  let html = '', left = false, shown = '';
  for (const r of rows) {
    if (r.c === 'eq') left = true;
    else { if (left && shown && shown !== 'ctx') html += '<div class="gap"></div>'; left = false; shown = r.c; }
    html += r.html;
  }
  return { html, changed: rows.some((r) => /new|rem|mod/.test(r.c)), added: rows.some((r) => /new|mod/.test(r.c)) };
}

module.exports = { renderDiff };
