// Which lines of a file are only a comment, for the Changes panel's "Hide comments". Injected into the page
// with toString(), so everything it needs is inside.
function makeCommentFinder() {
  const C = { line: ['//'], block: ['/*', '*/'], star: true }, SQL = { line: ['--'], block: ['/*', '*/'] }, HASH = { line: ['#'] }, XML = { line: [], block: ['<!--', '-->'] };
  const by = {};
  const add = (kind, exts) => exts.split(' ').forEach((e) => { by[e] = kind; });
  add(C, 'go js jsx ts tsx mjs cjs mts cts java kt kts c h cc cpp hpp cs rs swift scala dart proto css scss less php groovy gradle jsonc');
  add(SQL, 'sql pls pkb pks plb pck prc fnc trg vw');
  add(HASH, 'sh bash zsh py rb yaml yml toml mk makefile dockerfile conf env gitignore gitattributes properties ini cfg r ps1 pl tf');
  add(XML, 'html htm xml xsd svg vue md markdown');
  const kindOf = (path) => { const b = String(path).split('/').pop().toLowerCase(); return by[b] || by[b.slice(b.lastIndexOf('.') + 1)] || null; };
  // for one side of one hunk: feed it that side's lines in order → true when the line is only a comment
  function reader(path) {
    const k = kindOf(path); let open = false;
    return (text) => {
      if (!k) return false;
      const t = text.trim(); if (!t) return false;
      if (open) { const i = t.indexOf(k.block[1]); if (i < 0) return true; open = false; return !t.slice(i + k.block[1].length).trim(); }
      if (k.line.some((m) => t.startsWith(m))) return !/^(#!|\/\/go:|\/\/ \+build)/.test(t);   // those do something
      if (!k.block) return false;
      if (t.startsWith(k.block[0])) {
        const i = t.indexOf(k.block[1], k.block[0].length);
        if (i < 0) { open = true; return true; }
        return !t.slice(i + k.block[1].length).trim();
      }
      // a hunk can start inside a block comment
      return t === k.block[1] || (!!k.star && (t === '*' || t.startsWith('* ')));
    };
  }
  // rows: { t: 'hunk'|'ctx'|'add'|'del'|'eof', text } → those left without comments; a hunk with no change left goes too
  function strip(path, rows) {
    const out = []; let old, now, hunk = [], changed = false;
    const flush = () => { if (changed) out.push(...hunk); hunk = []; changed = false; };
    for (const r of rows) {
      if (r.t === 'hunk') { flush(); old = reader(path); now = reader(path); hunk.push(r); continue; }
      if (r.t === 'eof') { hunk.push(r); continue; }
      const a = r.t !== 'add' && old ? old(r.text) : false, b = r.t !== 'del' && now ? now(r.text) : false;
      if (r.t === 'del' ? a : b) continue;
      if (r.t !== 'ctx') changed = true;
      hunk.push(r);
    }
    flush();
    return out;
  }
  return { strip, reader, known: (path) => !!kindOf(path) };
}
module.exports = { makeCommentFinder };
