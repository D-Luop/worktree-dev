// New Session: what pasted text means (a ticket, a repo to clone) and which slug to give a new repo.

const SEG = '[A-Za-z0-9_.-]+';

// GitHub issue/PR URL or owner/repo#n → { repo, number, kind, url } | null
function parseTicket(text) {
  const s = String(text || '').trim();
  let m = s.match(new RegExp('^(?:https?://)?(?:www\\.)?github\\.com/(' + SEG + ')/(' + SEG + ')/(issues|pull)/(\\d+)(?:[/?#].*)?$', 'i'));
  if (m) return { repo: m[1] + '/' + m[2], number: +m[4], kind: m[3] === 'pull' ? 'pr' : 'issue', url: 'https://github.com/' + m[1] + '/' + m[2] + '/' + m[3] + '/' + m[4] };
  m = s.match(new RegExp('^(' + SEG + ')/(' + SEG + ')#(\\d+)$'));
  if (m) return { repo: m[1] + '/' + m[2], number: +m[3], kind: 'issue', url: 'https://github.com/' + m[1] + '/' + m[2] + '/issues/' + m[3] };
  return null;
}

// a GitHub URL, owner/repo, or any git URL → { url, name, github? } | null
function parseRepoSource(text) {
  const s = String(text || '').trim();
  let m = s.match(new RegExp('^(?:https?://)?(?:www\\.)?github\\.com/(' + SEG + ')/(' + SEG + ')(?:[/?#].*)?$', 'i'))
    || s.match(new RegExp('^git@github\\.com:(' + SEG + ')/(' + SEG + ')$', 'i'))
    || s.match(new RegExp('^(' + SEG + ')/(' + SEG + ')$'));
  if (m) {
    const name = m[2].replace(/\.git$/i, '');
    if (!name || name === '.' || name === '..') return null;
    return { url: 'https://github.com/' + m[1] + '/' + name + '.git', name, github: m[1] + '/' + name };
  }
  if (/^(?:https?|ssh|git|file):\/\/\S+$/i.test(s) || /^[\w.-]+@[\w.-]+:\S+$/.test(s)) {
    const name = s.replace(/[\\/]+$/, '').split(/[\\/:]/).pop().replace(/\.git$/i, '');
    return name ? { url: s, name } : null;
  }
  return null;
}

// owner/name of a `wtd repo ls` entry, if it's on GitHub
function githubOf(r) {
  if (r.github && r.github.repo) return r.github.repo;
  if (r.github_detected) return r.github_detected;
  const p = r.url && parseRepoSource(r.url);
  return p && p.github;
}

function repoFor(repos, github) {
  const want = String(github || '').toLowerCase();
  return (repos || []).find((r) => String(githubOf(r) || '').toLowerCase() === want) || null;
}

const RESERVED = ['plan', 'delegate', 'scratch'];

// `wtd repo add` slug rules: [A-Za-z0-9_-]{1,64}, not reserved
function validSlug(v, taken) {
  v = String(v || '').trim();
  if (!/^[A-Za-z0-9_-]{1,64}$/.test(v)) return 'Use letters, digits, - and _ (up to 64)';
  if (RESERVED.includes(v)) return '"' + v + '" is reserved';
  if ((taken || []).includes(v)) return 'A repo named "' + v + '" already exists';
  return null;
}

function proposeSlug(name, taken) {
  const base = String(name || '').toLowerCase().replace(/[^a-z0-9_-]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 58) || 'repo';
  for (let i = 1; ; i++) {
    const s = i === 1 ? base : base + '-' + i;
    if (!validSlug(s, taken)) return s;
  }
}

// The issues in sections: one per board status in the board's order, yours before everyone's. The backlog goes after the
// columns with work that's ready, and issues without a status last. → [{ name, items, status }]
function byStatus(items, columns, rest) {
  const later = (s) => /backlog|icebox|triage|later|someday/i.test(s);
  const order = [...new Set((columns || []).concat(items.map((i) => i.status).filter(Boolean)))];
  const names = order.filter((s) => !later(s)).concat(order.filter(later), '');
  const part = (l, title) => names.map((s) => ({ name: title(s), status: s, items: l.filter((i) => (i.status || '') === s) }));
  return part(items.filter((i) => i.mine), (s) => 'Assigned to you' + (s ? ' · ' + s : ''))
    .concat(part(items.filter((i) => !i.mine), (s) => s || (order.length ? 'No status' : rest))).filter((s) => s.items.length);
}

module.exports = { byStatus, parseTicket, parseRepoSource, githubOf, repoFor, validSlug, proposeSlug };
