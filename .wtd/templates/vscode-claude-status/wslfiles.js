// Files of a WSL worktree, read and written inside its distro through wsl.exe. VS Code keeps extensions
// from reading \\wsl.localhost, so the plan, previews and new files come this way. No vscode here.
const cp = require('child_process');
const { fromUnc } = require('./wslpath.js');

const DOCS = "find .claude/plans/active-plan.md .claude/previews -maxdepth 1 -type f -printf '%T@ %s %p\\0' 2>/dev/null; :";
const HIDE = 'd=.claude/previews/hidden; mkdir -p "$d" && n=$2$4; [ ! -e "$d/$n" ] || n=$2.$3$4; [ ! -e "$d/$n" ] && mv "$1" "$d/$n" && printf %s "$d/$n"';
// what `git diff` would print for files it doesn't track yet; big ones are left out
const NEW = 'xargs -0 -n 1 sh -c \'[ "$(stat -c %s -- "$1")" -gt "$0" ] || git diff --no-index --no-color -- /dev/null "$1" || :\' "$1"';

function sh(wt, script, args, input) {
  const w = fromUnc(wt);
  return new Promise((resolve, reject) => {
    const c = cp.execFile('wsl.exe', ['-d', w.distro, '--cd', w.linux, '--exec', 'sh', '-c', script, 'sh'].concat(args || []),
      { maxBuffer: 64 * 1024 * 1024, timeout: 60000, windowsHide: true, encoding: 'utf8' },
      (e, so, se) => (e ? reject(new Error((se || '').trim() || (e.killed ? 'WSL took too long to answer' : e.message))) : resolve(so)));
    c.stdin.on('error', () => {});
    c.stdin.end(input || '');
  });
}

// → { rel path: { mtimeMs, size } }: the plan and what is in .claude/previews
function parseDocs(out) {
  const docs = {};
  for (const l of out.split('\0')) {
    const m = /^([\d.]+) (\d+) ([\s\S]+)$/.exec(l);
    if (m) docs[m[3]] = { mtimeMs: Math.floor(m[1] * 1000), size: +m[2] };
  }
  return docs;
}
const docs = async (wt) => parseDocs(await sh(wt, DOCS));
const read = (wt, rel) => sh(wt, 'cat -- "$1"', [rel]);
const write = (wt, rel, text) => sh(wt, 'cat > "$1"', [rel], text);
const hide = (wt, rel, stem, stamp, ext) => sh(wt, HIDE, [rel, stem, stamp, ext]);
const newFiles = (wt, files, max) => (files.length ? sh(wt, NEW, [String(max)], files.join('\0') + '\0') : Promise.resolve(''));

module.exports = { docs, parseDocs, read, write, hide, newFiles };
