// The branch a worktree is compared with. wtd finds it the same way (changes.rs, worktree_base). No vscode here.
const cp = require('child_process');
const wsl = require('./wslpath.js');

const FILE = '.claude-base';

function git(wt, args) {
  return new Promise((resolve) => {
    const g = wsl.gitCommand(wt, args);
    cp.execFile(g.cmd, g.args, { maxBuffer: 16 * 1024 * 1024, timeout: 20000, windowsHide: true, encoding: 'utf8' }, (e, so) => resolve(e ? null : so));
  });
}

const plain = (r) => String(r || '').trim().replace(/^["']|["']$/g, '').replace(/^refs\/(remotes|heads)\//, '').replace(/^origin\//, '');

// `git grep` lines "<file>:<text>" of the two files → { own, pr }: what .claude-base says, and the base of
// the linked PR ("- OPEN · `head` → `base` · by @x", written by `wtd ticket sync`)
function parseFiles(out, branch) {
  const r = { own: '', pr: '' }, head = '`' + branch + '` → `';
  for (const l of (out || '').split('\n')) {
    if (l.startsWith(FILE + ':')) r.own = r.own || plain(l.slice(FILE.length + 1));
    else if (l.startsWith('.claude-ticket.md:- ') && !r.pr) { const i = l.indexOf(head); if (i >= 0) r.pr = l.slice(i + head.length).split('`')[0]; }
  }
  return r;
}
// the branches a branch was set to, newest first, from a reflog: its own, or HEAD's since it was checked out
function startedFrom(reflog, branch) {
  const out = [];
  for (const l of (reflog || '').split('\n')) {
    if (l.startsWith('checkout: moving from ') && l.endsWith(' to ' + branch)) break;
    const m = /^(?:branch: Created from|reset: moving to) (.+)$/.exec(l), r = m && plain(m[1]);
    if (r && r !== 'HEAD' && !/[~^@]/.test(r)) out.push(r);
  }
  return out;
}

// → { ref, why }: `origin/qa`, and where that comes from ('file' | 'pr' | 'start' | 'repo' | 'default');
// ref is '' when sitting on trunk. configured: the repo's setting.
async function find(wt, branch, configured) {
  const [refs, files, head, own, sym] = await Promise.all([
    git(wt, ['for-each-ref', '--format=%(refname)', 'refs/heads', 'refs/remotes/origin']),
    // read by git, so it works where VS Code won't let us into \\wsl.localhost
    git(wt, ['grep', '--no-index', '--no-color', '-e', '', '--', FILE, '.claude-ticket.md']),
    git(wt, ['log', '-g', '--max-count=500', '--format=%gs', 'HEAD', '--']),
    git(wt, ['log', '-g', '--max-count=500', '--format=%gs', 'refs/heads/' + branch, '--']),
    git(wt, ['symbolic-ref', '-q', 'refs/remotes/origin/HEAD']),
  ]);
  const have = new Set((refs || '').split('\n'));
  const ref = (b) => (!b || b === branch ? '' : have.has('refs/remotes/origin/' + b) ? 'origin/' + b : have.has('refs/heads/' + b) ? b : '');
  const f = parseFiles(files, branch);
  const tries = [['file', f.own], ['pr', f.pr]].concat(startedFrom(head, branch).concat(startedFrom(own, branch)).map((b) => ['start', b]), [['repo', configured], ['default', plain(sym)]]);
  for (const [why, b] of tries) { const r = ref(b); if (r) return { ref: r, why }; }
  if (sym && plain(sym) === branch) return { ref: 'origin/' + branch, why: 'default' };
  for (const b of ['main', 'master']) if (ref(b)) return { ref: ref(b), why: 'default' };
  return { ref: '', why: 'default' };
}

module.exports = { FILE, find, parseFiles, startedFrom };
