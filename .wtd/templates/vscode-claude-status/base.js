// The branch a worktree is compared with. wtd finds it the same way (changes.rs, worktree_base). No vscode here.
const { many, git } = require('./gitrun.js');

const FILE = '.claude-base';
const TICKET = ['github-issue-spec.md', '.claude-ticket.md'];   // the second is its name in older versions

const plain = (r) => String(r || '').trim().replace(/^["']|["']$/g, '').replace(/^refs\/(remotes|heads)\//, '').replace(/^origin\//, '');

// `git grep` lines "<file>:<text>" of those files → { own, pr }: what .claude-base says, and the base of
// the linked PR ("- OPEN · `head` → `base` · by @x", written by `wtd ticket sync`)
function parseFiles(out, branch) {
  const r = { own: '', pr: '' }, head = '`' + branch + '` → `';
  for (const l of (out || '').split('\n')) {
    if (l.startsWith(FILE + ':')) r.own = r.own || plain(l.slice(FILE.length + 1));
    else if (TICKET.some((f) => l.startsWith(f + ':- ')) && !r.pr) { const i = l.indexOf(head); if (i >= 0) r.pr = l.slice(i + head.length).split('`')[0]; }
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
const reflog = (ref) => ['log', '-g', '--max-count=500', '--format=%gs', ref, '--'];
// what to ask git; the answers go to `pick`
const ASK = [
  ['for-each-ref', '--format=%(refname)', 'refs/heads', 'refs/remotes/origin'],
  // read by git, so it works where VS Code won't let us into \\wsl.localhost
  ['grep', '--no-index', '--no-color', '-e', '.', '--', FILE].concat(TICKET),
  reflog('HEAD'),
  ['symbolic-ref', '-q', 'refs/remotes/origin/HEAD'],
];
const find = async (wt, branch, configured) => pick(wt, branch, configured, await many(wt, ASK));
async function pick(wt, branch, configured, [refs, files, head, sym]) {
  const have = new Set((refs || '').split('\n'));
  const ref = (b) => (!b || b === branch ? '' : have.has('refs/remotes/origin/' + b) ? 'origin/' + b : have.has('refs/heads/' + b) ? b : '');
  const f = parseFiles(files, branch);
  const first = (why, names) => { for (const b of names) { const r = ref(b); if (r) return { ref: r, why }; } return null; };
  const known = first('file', [f.own]) || first('pr', [f.pr]) || first('start', startedFrom(head, branch))
    || first('start', startedFrom(await git(wt, reflog('refs/heads/' + branch)), branch))   // rarely needed: one more trip
    || first('repo', [configured]) || first('default', [plain(sym)]);
  if (known) return known;
  if (sym && plain(sym) === branch) return { ref: 'origin/' + branch, why: 'default' };
  for (const b of ['main', 'master']) if (ref(b)) return { ref: ref(b), why: 'default' };
  return { ref: '', why: 'default' };
}

module.exports = { FILE, ASK, find, pick, parseFiles, startedFrom };
