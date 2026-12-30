// Worktrees of a peer: another WorkTreeDev (Windows seen from WSL, or the other way round) whose rows
// the daemon mixes with ours. Their slug carries its name (`app@windows`), so `slug + '/' + name` stays
// unique. Pure helpers, checked with plain node (check-peers.js).

const wsl = require('./wslpath.js');

// 'app@windows' → { slug: 'app', peer: 'windows' }; peer is '' for one of ours
function split(slug) {
  const s = String(slug || ''), i = s.indexOf('@');
  return i < 0 ? { slug: s, peer: '' } : { slug: s.slice(0, i), peer: s.slice(i + 1) };
}

// the session's tab: the worktree's name, told apart from a local one of the same name
function tabName(slug, name) { const p = split(slug).peer; return p ? name + ' @' + p : name; }

// what runs a plain shell in a row's folder: terminal options, or null for this machine's own shell there
function shell(row, isWin) {
  if (!row || !row.peer) return isWin ? wsl.wslShell(row) : null;
  const m = /^wsl:(.+)$/.exec(row.platform || '');
  if (isWin) return m && row.peer_path ? { shellPath: 'wsl.exe', shellArgs: ['-d', m[1], '--cd', row.peer_path] } : null;
  // from a distro: PowerShell through interop, so tools and line endings are the Windows ones
  return row.platform === 'windows' && row.path ? { shellPath: 'powershell.exe', shellArgs: ['-NoLogo'], cwd: row.path } : null;
}

// why its Changes, plan and previews can't be shown; '' when they can
function noFiles(row) {
  if (!row || !row.peer) return '';
  if (row.unreachable) return row.peer + ' isn’t connected, so its files can’t be shown.';
  return row.path ? '' : 'Its files are on ' + row.peer + ' and can’t be reached from here.';
}

// { text, tip } for the row's badge
function badge(row) {
  if (!row.peer) return null;
  const m = /^wsl:(.+)$/.exec(row.platform || '');
  return { text: m ? '🐧 WSL' : row.platform === 'windows' ? 'Windows' : row.peer,
    tip: (row.unreachable ? 'Not connected to ' : 'Runs on ') + row.peer + (m ? ' (WSL ' + m[1] + ')' : '') };
}

// Usage limits here and on the peers, one entry per login: `places` says where it is signed in, `ids`
// under which account names. A peer's signed-out accounts are left out.
// `there`: [{ peer, text, accounts }]
function mergeAccounts(here, hereText, there) {
  const out = [], byLogin = new Map();
  const add = (a, peer, text) => {
    const provider = a.provider || 'claude', key = !a.nologin && a.email ? provider + ' ' + a.email : '';
    const got = key && byLogin.get(key);
    if (!got) {
      const row = Object.assign({}, a, { provider, places: [text], ids: [{ peer, name: a.name }] });
      out.push(row); if (key) byLogin.set(key, row);
      return;
    }
    got.ids.push({ peer, name: a.name });
    if (!got.places.includes(text)) got.places.push(text);
    if ((a.ts || 0) > (got.ts || 0)) Object.assign(got, { five_hour: a.five_hour, seven_day: a.seven_day, ts: a.ts });
  };
  for (const a of here) add(a, '', hereText);
  for (const t of there) for (const a of t.accounts) if (!a.nologin) add(a, t.peer, t.text);
  return out;
}

// Where a session can run, each distro once: a connected WorkTreeDev inside a distro stands for it, and
// keeps our own way in as `direct`, for a repo that isn't set up over there.
function onePerDistro(list) {
  const inside = new Set(list.filter((p) => p.kind === 'peer' && p.ok).map((p) => p.platform));
  return list.filter((p) => !(p.kind === 'wsl' && inside.has(p.id)))
    .map((p) => (p.kind === 'peer' && p.ok ? Object.assign({}, p, { direct: list.find((d) => d.kind === 'wsl' && d.id === p.platform) || null }) : p));
}

// an install in WSL seen from Windows: its daemon starts, stops and restarts with ours
function follows(p) {
  const c = (p && p.command) || [], exe = String(c[0] || '').split(/[\\/]/).pop().toLowerCase();
  return (exe === 'wsl.exe' || exe === 'wsl') && c[c.length - 1] === '--start';
}

module.exports = { follows, onePerDistro, mergeAccounts, split, tabName, shell, noFiles, badge };
