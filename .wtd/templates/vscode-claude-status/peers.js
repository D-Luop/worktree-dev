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

module.exports = { split, tabName, shell, noFiles, badge };
