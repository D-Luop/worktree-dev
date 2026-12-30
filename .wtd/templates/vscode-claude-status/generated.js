// Which files of a diff are generated: marked linguist-generated in .gitattributes, or with a generator's
// marker in their first lines (as in .wtd/hooks/generated-filter.sh). No vscode here.
const cp = require('child_process');
const wsl = require('./wslpath.js');

const MARK = /Code generated .* DO NOT EDIT|@generated|AUTO-GENERATED|COPIED VERBATIM/;
const HEAD_LINES = 5;
const MAX_READ = 400;        // files looked into per diff, and what git may print for them
const MAX_BYTES = 64 * 1024 * 1024;
const cache = new Map();     // worktree + path → verdict; it doesn't change while you work

function pipe(wt, args, input) {
  return new Promise((resolve) => {
    const g = wsl.gitCommand(wt, args);
    const c = cp.execFile(g.cmd, g.args, { maxBuffer: MAX_BYTES, timeout: 30000, windowsHide: true, encoding: 'buffer' }, (e, so) => resolve(so || Buffer.alloc(0)));
    c.stdin.on('error', () => {});
    c.stdin.end(input);
  });
}

// the marker as far as the patch itself shows the top of the file → true | false | null (not shown)
function inPatch(patch) {
  const lines = (patch || '').split('\n'), m = /^@@ -(\d+)(?:,\d+)? \+(\d+)/.exec(lines[0] || '');
  if (!m || +m[1] > 1 || +m[2] > 1) return null;
  return MARK.test(lines.slice(1, HEAD_LINES + 1).join('\n'));
}

// `git cat-file --batch` output → for each path asked for, whether its first lines have the marker
function parseBatch(out, paths) {
  const got = new Map(); let pos = 0;
  for (const p of paths) {
    const nl = out.indexOf(10, pos); if (nl < 0) break;
    const m = / blob (\d+)$/.exec(out.toString('utf8', pos, nl)); pos = nl + 1;
    if (!m) { got.set(p, false); continue; }
    got.set(p, MARK.test(out.toString('utf8', pos, pos + Math.min(+m[1], 4096)).split('\n').slice(0, HEAD_LINES).join('\n')));
    pos += +m[1] + 1;
  }
  return got;
}

// files: gitparse entries → sets `gen` on each. ref: a commit that has them (deleted ones aren't looked into)
async function mark(wt, ref, files) {
  const key = (f) => wt + '\0' + f.path, todo = files.filter((f) => !cache.has(key(f)));
  if (todo.length) {
    if (cache.size > 100000) cache.clear();
    const a = (await pipe(wt, ['check-attr', '-z', '--stdin', 'linguist-generated'], todo.map((f) => f.path).join('\0') + '\0')).toString('utf8').split('\0');
    const attr = new Map(); for (let i = 0; i + 2 < a.length; i += 3) attr.set(a[i], a[i + 2]);
    const look = [];
    for (const f of todo) {
      const v = attr.get(f.path);
      if (v === 'true' || v === 'set') cache.set(key(f), true);
      else if (v === 'false' || v === 'unset') cache.set(key(f), false);
      else { const g = inPatch(f.patch); if (g !== null) cache.set(key(f), g); else if (f.status !== 'deleted' && !f.binary && !f.untracked && !/\n/.test(f.path)) look.push(f); }
    }
    if (look.length) {
      const some = look.slice(0, MAX_READ), at = (f) => ref + ':' + (ref === 'HEAD' && f.from ? f.from : f.path);
      const got = parseBatch(await pipe(wt, ['cat-file', '--batch'], some.map(at).join('\n') + '\n'), some.map((f) => f.path));
      for (const f of some) if (got.has(f.path)) cache.set(key(f), got.get(f.path));
    }
  }
  for (const f of files) f.gen = cache.get(key(f)) === true;
  return files;
}

module.exports = { mark, inPatch, parseBatch };
