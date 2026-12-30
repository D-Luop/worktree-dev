// Markdown → HTML for the Changes panel (the plan and .claude/previews/*.md). The text comes from an
// agent, so nothing in it reaches the page as markup: all HTML is escaped, links are http(s)/mailto or a
// file of the worktree, images become links. No mermaid: its source shows as a code block.
//
// Links to files are <a data-file data-line> and checkboxes <input data-line>; the panel acts on both.
// Line numbers are 0-based indexes into md.split('\n').

const syntax = require('./syntax.js').makeSyntax();
const MAX_DEPTH = 24;
const esc = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;').replace(/'/g, '&#39;');

// 'pkg/a.go:40-62' → { file, line }; the name needs an extension so `localhost:8080` isn't one
const REF = /^((?:[A-Za-z]:)?[\w@.+\-/\\]*[\w)\]]\.[A-Za-z]\w{0,9}):(\d{1,7})(?:-\d{1,7})?$/;
const NOT_A_FILE = /\.(?:com|org|net|io|dev|local)$/i;
function fileRef(s) {
  const m = REF.exec(s);
  return m && !NOT_A_FILE.test(m[1]) ? { file: m[1], line: +m[2] } : null;
}
const fileLink = (r, html) => '<a href="#" data-file="' + esc(r.file) + '"' + (r.line ? ' data-line="' + r.line + '"' : '') + '>' + html + '</a>';

// the opening tag for a markdown link's target, or null when it isn't allowed
function linkTag(url) {
  const u = url.replace(/[\u0000-\u0020]/g, '');
  const ref = fileRef(u);
  if (ref) return fileLink(ref, '').slice(0, -4);
  if (/^(?:https?:\/\/|mailto:)/i.test(u)) return '<a href="' + esc(u) + '" title="' + esc(u) + '">';
  if (!u || /^[a-z][a-z0-9+.-]*:/i.test(u) || /^[#?]|^[\\/]{2}/.test(u)) return null;
  let file = u.replace(/[?#].*$/, '');
  const line = /#L(\d{1,7})/.exec(u);
  try { file = decodeURIComponent(file); } catch {}
  return fileLink({ file, line: line ? +line[1] : 0 }, '').slice(0, -4);
}

function inline(src) {
  const held = [];
  const hold = (h) => '\0' + (held.push(h) - 1) + '\0';   // finished HTML, out of reach of the later rules
  let s = String(src).replace(/\0/g, '');
  s = s.replace(/(?<!`)(`+)(?!`)([^]*?[^`])\1(?!`)/g, (m, t, c) => {
    c = c.replace(/\n/g, ' ');
    if (/^ .* $/.test(c) && c.trim()) c = c.slice(1, -1);
    const h = '<code>' + esc(c) + '</code>', ref = fileRef(c);
    return hold(ref ? fileLink(ref, h) : h);
  });
  s = s.replace(/\\([\\`*_{}[\]()#+\-.!|<>~])/g, (m, c) => hold(esc(c)));
  s = s.replace(/!?\[([^[\]]*)\]\(\s*<?((?:[^\s()<>]|\([^\s()<>]*\))+)>?(?:\s+(?:"[^"]*"|'[^']*'))?\s*\)/g, (m, label, url) => {
    if (url.includes('\0')) return m;
    const tag = linkTag(url);
    if (!tag) return label;
    return hold(tag) + (label || esc(url)) + hold('</a>');
  });
  s = s.replace(/<?\bhttps?:\/\/[^\s<>"'`\0]+>?/g, (m) => {
    const angled = m[0] === '<' && m.endsWith('>');
    let u = m.replace(/^<|>$/g, ''), rest = '';
    if (!angled) {
      const t = /[.,;:!?*_~]+$/.exec(u); if (t) { rest = t[0]; u = u.slice(0, -rest.length); }
      if (u.endsWith(')') && !u.includes('(')) { rest = ')' + rest; u = u.slice(0, -1); }
    }
    return (!angled && m[0] === '<' ? '<' : '') + hold('<a href="' + esc(u) + '">' + esc(u) + '</a>') + rest;
  });
  s = s.replace(/(^|[\s(,;])([\w@.+\-/\\]+\.[A-Za-z]\w{0,9}:\d{1,7}(?:-\d{1,7})?)(?![\w:/])/g, (m, pre, r) => {
    const ref = fileRef(r);
    return ref ? pre + hold(fileLink(ref, esc(r))) : m;
  });
  s = esc(s)
    .replace(/\*\*\*(?=\S)([^*]+?)\*\*\*/g, '<strong><em>$1</em></strong>')
    .replace(/\*\*(?=\S)([^]*?\S)\*\*/g, '<strong>$1</strong>')
    .replace(/(^|[^\w])__(?=\S)([^]*?\S)__(?!\w)/g, '$1<strong>$2</strong>')
    .replace(/(^|[^*\w])\*(?=[^\s*])([^*]*[^\s*])\*(?![*\w])/g, '$1<em>$2</em>')
    .replace(/(^|[^\w])_(?=[^\s_])([^_]*[^\s_])_(?!\w)/g, '$1<em>$2</em>')
    .replace(/~~(?=\S)([^~]*\S)~~/g, '<del>$1</del>')
    .replace(/(?: {2,}|\\)\n/g, '<br>\n');
  return s.replace(/\0(\d+)\0/g, (m, i) => held[+i]);
}

// ---------- blocks ----------
const FENCE = /^\s*(`{3,}|~{3,})\s*([^`]*)$/;
const HEAD = /^\s{0,3}(#{1,6})(?:\s+(.*?))?(?:\s+#+)?\s*$/;
const RULE = /^\s*(?:(?:-\s*){3,}|(?:\*\s*){3,}|(?:_\s*){3,})$/;
const ITEM = /^(\s*)([-*+]|\d{1,9}[.)])(?:(\s+)(.*))?$/;
const QUOTE = /^\s*>\s?/;
const DELIM = /^\s*\|?\s*:?-+:?\s*(?:\|\s*:?-+:?\s*)*\|?\s*$/;
const blank = (s) => !s.trim();
const indent = (s) => /^ */.exec(s)[0].length;

const cells = (row) => row.trim().replace(/^\|/, '').replace(/((?:^|[^\\])(?:\\\\)*)\|$/, '$1')
  .split(/(?<!\\)\|/).map((c) => c.trim().replace(/\\\|/g, '|'));
const isTable = (L, i) => i + 1 < L.length && L[i].s.includes('|') && L[i + 1].s.includes('-')
  && DELIM.test(L[i + 1].s) && cells(L[i].s).length === cells(L[i + 1].s).length && (L[i + 1].s.includes('|') || /^\s*\|/.test(L[i].s));
const starts = (L, i) => { const s = L[i].s; return FENCE.test(s) || HEAD.test(s) || RULE.test(s) || ITEM.test(s) || QUOTE.test(s) || isTable(L, i); };

// <!-- comments --> are hidden, except in code; line numbers stay put. An unclosed one is shown.
function dropComments(lines) {
  let fence = null;
  for (let i = 0; i < lines.length; i++) {
    const f = FENCE.exec(lines[i]);
    if (fence) { if (f && f[1][0] === fence[0] && f[1].length >= fence.length && !f[2].trim()) fence = null; continue; }
    if (f) { fence = f[1]; continue; }
    let from = 0;
    for (;;) {
      const s = lines[i], at = s.indexOf('<!--', from);
      if (at < 0) break;
      if ((s.slice(0, at).match(/`/g) || []).length % 2) { from = at + 4; continue; }
      let j = i, end = s.indexOf('-->', at + 4);
      while (end < 0 && ++j < lines.length) end = lines[j].indexOf('-->');
      if (end < 0) return lines;
      if (j === i) lines[i] = s.slice(0, at) + s.slice(end + 3);
      else { lines[i] = s.slice(0, at); for (let k = i + 1; k < j; k++) lines[k] = ''; lines[j] = lines[j].slice(end + 3); }
    }
  }
  return lines;
}

function blocks(L, o, depth) {
  if (depth > MAX_DEPTH) return '<p>' + esc(L.map((l) => l.s).join('\n')) + '</p>';
  let h = '', i = 0;
  while (i < L.length) {
    const s = L[i].s; let m;
    if (blank(s)) { i++; continue; }
    if ((m = FENCE.exec(s))) {
      const pad = indent(s), body = []; i++;
      const close = new RegExp('^\\s*' + m[1][0] + '{' + m[1].length + ',}\\s*$');
      while (i < L.length && !close.test(L[i].s)) { body.push(L[i].s.slice(Math.min(pad, indent(L[i].s)))); i++; }
      i++;
      const lang = m[2].trim().split(/\s+/)[0].toLowerCase();
      if (lang === 'mermaid') h += '<div class="md-note">Diagrams aren\'t drawn here · mermaid source</div>';
      h += '<pre><code>' + (lang === 'diff' || lang === 'patch' ? body.map(diffLine).join('\n') : (lang && syntax.code(lang, body.join('\n'))) || esc(body.join('\n'))) + '</code></pre>';
    } else if ((m = HEAD.exec(s))) { h += '<h' + m[1].length + '>' + inline(m[2] || '') + '</h' + m[1].length + '>'; i++; }
    else if (RULE.test(s)) { h += '<hr>'; i++; }
    else if (isTable(L, i)) {
      const al = cells(L[i + 1].s).map((c) => (/^:-+:$/.test(c) ? 'center' : /-:$/.test(c) ? 'right' : ''));
      const row = (r, t) => { const c = cells(r); return '<tr>' + al.map((a, k) => '<' + t + (a ? ' class="' + a + '"' : '') + '>' + inline(c[k] || '') + '</' + t + '>').join('') + '</tr>'; };
      h += '<div class="md-tw"><table><thead>' + row(s, 'th') + '</thead><tbody>'; i += 2;
      while (i < L.length && !blank(L[i].s) && L[i].s.includes('|')) h += row(L[i++].s, 'td');
      h += '</tbody></table></div>';
    } else if (QUOTE.test(s)) {
      const q = [];
      while (i < L.length && !blank(L[i].s) && (QUOTE.test(L[i].s) || !starts(L, i))) { q.push({ s: L[i].s.replace(QUOTE, ''), n: L[i].n }); i++; }
      h += '<blockquote>' + blocks(q, o, depth + 1) + '</blockquote>';
    } else if (ITEM.test(s)) { const r = list(L, i, o, depth); h += r.h; i = r.i; }
    else {
      const p = [s.trimStart()]; i++;
      while (i < L.length && !blank(L[i].s) && !starts(L, i)) p.push(L[i++].s.trimStart());
      h += '<p>' + inline(p.join('\n').trimEnd()) + '</p>';
    }
  }
  return h;
}
const diffLine = (l) => (/^\+(?!\+\+ )/.test(l) ? '<span class="a">' + esc(l) + '</span>' : /^-(?!-- )/.test(l) ? '<span class="d">' + esc(l) + '</span>' : esc(l));

// One list: its items sit at (about) the same indent; anything indented 2+ past the marker is inside the item.
function list(L, i, o, depth) {
  const first = ITEM.exec(L[i].s), base = first[1].length, ordered = /\d/.test(first[2]);
  let h = ordered ? '<ol' + (parseInt(first[2], 10) === 1 ? '' : ' start="' + parseInt(first[2], 10) + '"') + '>' : '<ul>';
  while (i < L.length) {
    const m = ITEM.exec(L[i].s);
    if (!m || m[1].length < base || m[1].length > base + 1 || /\d/.test(m[2]) !== ordered || RULE.test(L[i].s)) break;
    const n = L[i].n, inner = [];
    let text = m[4] || '', width = m[1].length + m[2].length + Math.min((m[3] || ' ').length, 4);
    const task = /^\[([ xX])\](?:\s+(.*))?$/.exec(text);
    if (task) text = task[2] || '';
    const lead = [text]; i++;
    // the item's own text: lines up to a blank one or a new block
    if (FENCE.test(text) || QUOTE.test(text) || HEAD.test(text)) { lead.pop(); inner.push({ s: text, n }); }
    else while (i < L.length && !blank(L[i].s) && !starts(L, i)) lead.push(L[i++].s.trimStart());
    for (; i < L.length; i++) {
      if (blank(L[i].s)) {
        let j = i; while (j < L.length && blank(L[j].s)) j++;
        if (j >= L.length || indent(L[j].s) < base + 2) break;
        inner.push({ s: '', n: L[i].n }); continue;
      }
      const d = indent(L[i].s);
      if (d < base + 2) break;
      inner.push({ s: L[i].s.slice(Math.min(d, width)), n: L[i].n });
    }
    // items separated by blank lines are still one list
    let j = i; while (j < L.length && blank(L[j].s)) j++;
    if (j < L.length && j > i && ITEM.test(L[j].s) && indent(L[j].s) >= base) i = j;
    const done = task && task[1] !== ' ';
    h += task ? '<li class="task' + (done ? ' done' : '') + '"><input type="checkbox"' + (done ? ' checked' : '') + (o.tasks ? ' data-line="' + n + '"' : ' disabled') + '><div class="tx">' : '<li>';
    h += '<span class="ld">' + inline(lead.join('\n').trimEnd()) + '</span>';
    if (task && o.start && depth === 0 && !done) h += '<button class="tgl go" title="Tell this worktree\'s session to start this step">Start</button>';
    h += blocks(inner, o, depth + 1) + (task ? '</div>' : '') + '</li>';
  }
  return { h: h + (ordered ? '</ol>' : '</ul>'), i };
}

// o.tasks: checkboxes can be ticked · o.start: top-level open tasks get a Start button
function render(md, o) {
  const lines = String(md).replace(/^\uFEFF|\0/g, '').split('\n').map((l) => l.replace(/\r$/, '').replace(/^[ \t]+/, (w) => w.replace(/\t/g, '    ')));
  return blocks(dropComments(lines).map((s, n) => ({ s, n })), o || {}, 0);
}

module.exports = { render, inline, fileRef };
