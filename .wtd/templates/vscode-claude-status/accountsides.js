// Accounts on both sides (Settings ▸ Accounts): this install's logins next to those of the installs linked to
// it, one card per account name, since a session picks its login by name on the side it runs on. Every side
// keeps its own logins; nothing is copied between them. Checked with plain node (check-accountsides.js).

// The linked installs a sign-in can run on → [{ peer, text }]: ones we start through a command of our own.
// `label(peer)`: how it is named in the page.
function sides(peers, label) {
  return (peers || []).filter((p) => p.state === 'connected' && login(p.command, 'claude', 'x')).map((p) => ({ peer: p.name, text: label(p) }));
}

// The command that signs in over there, next to the one that starts its bridge: `… wtd bridge [--start]`.
// → [exe, args], or null when we can't talk to a program there (a sign-in needs its input and output live).
function login(command, provider, name) {
  const c = command || [], i = c.lastIndexOf('bridge');
  if (i < 1) return null;
  const args = ['account', 'login', provider, name, '--paste'], wtd = c[i - 1];
  if (i === 1) return [wtd, args];
  const wsl = /(^|[\\/])wsl(\.exe)?$/i.test(c[0]) && c[i - 2] === '--exec';
  // a login shell, for the PATH that has claude and codex on it
  return wsl ? [c[0], c.slice(1, i - 1).concat('bash', '-lc', 'PATH="$HOME/.local/bin:$PATH"; exec "$0" "$@"', wtd, args)] : null;
}

// A sign-in's key, the same in the page: `<provider>:<name>`, with `<peer>/` in front for another side.
const key = (provider, name, peer) => (peer ? peer + '/' : '') + provider + ':' + name;

// `own`: accounts here; `there`: [{ peer, text, accounts, codex }] → [{ provider, name, sides: [{ peer, text, codex, account|null }] }]
function cards(own, here, there) {
  const all = [Object.assign({ peer: '', accounts: own }, here)].concat(there), out = [];
  for (const s of all) for (const a of s.accounts) if (!out.some((c) => c.provider === a.provider && c.name === a.name)) out.push({ provider: a.provider, name: a.name });
  const first = (c) => (c.name === 'default' ? 0 : 1);
  out.sort((a, b) => first(a) - first(b));
  for (const c of out) c.sides = all.map((s) => ({ peer: s.peer, text: s.text, codex: s.codex !== false, account: s.accounts.find((a) => a.provider === c.provider && a.name === c.name) || null }));
  return out;
}

module.exports = { sides, login, key, cards };
