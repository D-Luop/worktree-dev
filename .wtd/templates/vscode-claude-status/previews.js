// What the Changes panel shows beside the diff, read straight from the worktree: the plan
// (.claude/plans/active-plan.md) and the previews (.claude/previews/*.md, or *.html for a mockup), plus
// mockups staged by the `preview` command. No vscode here, so check-markdown.js can run it.
const fs = require('fs');
const path = require('path');
const { there } = require('./wslpath.js');

const planFile = (wt) => path.join(wt, '.claude', 'plans', 'active-plan.md');
const previewDir = (wt) => path.join(wt, '.claude', 'previews');

// [{ id: 'md:notes', label, kind: 'md'|'html', file, staged? }] by label. A staged 'plan' is an older
// version's HTML copy of the plan. A mockup in the worktree wins over a staged one of the same name.
// `names`: what .claude/previews holds, when it can't be read from here.
function scan(wt, stagedDir, names) {
  const out = new Map();
  const add = (dir, re, staged, listed) => {
    let es = listed && listed.map((name) => ({ name, isFile: () => true }));
    if (!es) try { es = fs.readdirSync(dir, { withFileTypes: true }); } catch { return; }
    for (const e of es) {
      const m = re.exec(e.name);
      if (!m || !e.isFile() || e.name.startsWith('.') || (staged && m[1] === 'plan')) continue;
      const kind = m[2].toLowerCase(), id = kind + ':' + m[1];
      if (!out.has(id)) out.set(id, { id, label: m[1], kind, file: path.join(dir, e.name), staged });
    }
  };
  add(previewDir(wt), /^(.+)\.(md|html)$/i, false, names);
  if (stagedDir) add(stagedDir, /^(.+)\.(html)$/i, true);
  return [...out.values()].sort((a, b) => a.label.localeCompare(b.label) || (a.kind < b.kind ? 1 : -1));
}

const stamp = () => new Date().toISOString().replace(/\D/g, '').slice(0, 14);

// Move a preview into .claude/previews/hidden/, never over a file that is already there.
function hide(wt, file) {
  const dir = path.join(previewDir(wt), 'hidden');
  fs.mkdirSync(dir, { recursive: true });
  const ext = path.extname(file), stem = path.basename(file, ext), t = stamp();
  let name = stem + ext;
  for (let n = 1; fs.existsSync(path.join(dir, name)); n++) name = stem + '.' + t + (n > 1 ? '-' + n : '') + ext;
  const to = path.join(dir, name);
  try { fs.renameSync(file, to); }
  catch (e) {
    if (e.code !== 'EXDEV') throw e;   // a staged mockup on another drive
    fs.copyFileSync(file, to, fs.constants.COPYFILE_EXCL); fs.unlinkSync(file);
  }
  return to;
}

const BOX = /^(\s*(?:>\s?)*\s*(?:[-*+]|\d{1,9}[.)])\s+\[)[ xX](\](?:\s|$))/;

// `text` with the checkbox on a 0-based line ticked or cleared; null unless that line still is
// what `rendered` had there
function ticked(text, rendered, line, checked) {
  const L = text.split('\n'), was = String(rendered).split('\n')[line];
  if (!Number.isInteger(line) || was === undefined || L[line] !== was || !BOX.test(was)) return null;
  L[line] = was.replace(BOX, '$1' + (checked ? 'x' : ' ') + '$2');
  return L.join('\n');
}

// Tick or clear the checkbox on a 0-based line. False, and nothing written, unless that line is still
// what `rendered` (the text the page was made from) had there. The rest of the file stays byte for byte.
function setTask(file, rendered, line, checked) {
  const buf = fs.readFileSync(file), text = buf.toString('utf8');
  if (!Buffer.from(text, 'utf8').equals(buf)) return false;
  const out = ticked(text, rendered, line, checked);
  if (out === null) return false;
  fs.writeFileSync(file, out);
  return true;
}

// A path written in a plan or preview → the file, or null when it is outside the worktree or missing.
// Tried from the worktree root, then from the document's own folder.
function resolveFile(wt, doc, ref) {
  for (const base of [wt, path.dirname(doc)]) {
    const fp = path.resolve(base, ref), rel = path.relative(wt, fp);
    if (!rel || rel.startsWith('..') || path.isAbsolute(rel)) continue;
    if (there(fp)) return fp;
  }
  return null;
}

module.exports = { planFile, scan, hide, stamp, ticked, setTask, resolveFile };
