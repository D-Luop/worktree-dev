// Runs git for the Changes panel. For a WSL worktree every call goes through wsl.exe, which costs a tenth
// of a second and now and then hangs for many: so several commands go in one call, and a call that doesn't
// answer gets a second one beside it. Reading only: a command may run twice. No vscode here.
const cp = require('child_process');
const wsl = require('./wslpath.js');

const SECOND_TRY_MS = 4000;

// → { out: Buffer } or { error, killed, code }
function once(cmd, args, o, kids) {
  return new Promise((resolve) => {
    const c = cp.execFile(cmd, args, { maxBuffer: o.maxBuffer || 64 * 1024 * 1024, timeout: o.timeout || 20000, windowsHide: true, encoding: 'buffer' },
      (e, so, se) => resolve(!e ? { out: so } : { error: String(se || '').trim().split('\n').pop() || e.message, killed: e.killed, code: e.code, out: so }));
    kids.push(c);
    c.stdin.on('error', () => {});
    c.stdin.end(o.input || '');
  });
}
async function run(cmd, args, o) {
  o = o || {};
  const kids = [], first = once(cmd, args, o, kids);
  if (!o.again) return first;
  let timer; const slow = new Promise((r) => { timer = setTimeout(() => r(null), o.secondTry || SECOND_TRY_MS); });
  const quick = await Promise.race([first, slow]);
  clearTimeout(timer);
  if (quick) return quick;
  const second = once(cmd, args, o, kids);
  const good = (p) => p.then((r) => (r.killed ? new Promise(() => {}) : r));   // one that timed out loses to the other
  const r = await Promise.race([good(first), good(second), Promise.all([first, second]).then((x) => x[0])]);
  for (const k of kids) { try { k.kill(); } catch {} }
  return r;
}

const exec = (wt, args, o) => { const g = wsl.gitCommand(wt, args); return run(g.cmd, g.args, Object.assign({ again: !!wsl.fromUnc(wt) }, o)); };
// → its output, or null when it fails
const git = async (wt, args) => { const r = await exec(wt, args); return r.error ? null : r.out.toString('utf8'); };

const quote = (s) => "'" + String(s).replace(/'/g, "'\\''") + "'";
// a shell script that runs them side by side and prints "<exit code> <bytes>\n<output>" for each
function script(list) {
  return 'd=$(mktemp -d) || exit 1\ntrap \'rm -rf "$d"\' EXIT\n'
    + list.map((a, i) => '{ git ' + a.map(quote).join(' ') + ' >"$d/' + i + '" 2>/dev/null </dev/null; echo $? >"$d/' + i + '.c"; } &\n').join('')
    + 'wait\nfor i in ' + list.map((_, i) => i).join(' ') + '; do echo "$(cat "$d/$i.c") $(($(wc -c <"$d/$i")))"; cat "$d/$i"; done\n';
}
function parse(buf, n) {
  const out = []; let pos = 0;
  while (out.length < n) {
    const nl = buf.indexOf(10, pos), m = nl < 0 ? null : /^(\d+) (\d+)$/.exec(buf.toString('latin1', pos, nl));
    if (!m) return null;
    out.push(m[1] === '0' ? buf.toString('utf8', nl + 1, nl + 1 + +m[2]) : null); pos = nl + 1 + +m[2];
  }
  return out;
}
// several git commands → their outputs in order, null for one that fails
async function many(wt, list) {
  const w = wsl.fromUnc(wt);
  if (!w) return Promise.all(list.map((a) => git(wt, a)));
  const r = await run('wsl.exe', ['-d', w.distro, '--cd', w.linux, '--exec', 'sh'], { again: true, input: script(list) });
  return (!r.error && parse(r.out, list.length)) || list.map(() => null);
}

module.exports = { run, exec, git, many, script, parse };
