// Installing the Codex CLI from Settings, wherever sessions run and it is missing: this computer and its WSL
// distros, at the same time and without a terminal. Checked with plain node (check-codexinstall.js).

const cp = require('child_process');
const os = require('os');

const PKG = '@openai/codex';
const TIMEOUT = 10 * 60000;

// Not Windows' npm, which a distro can have on its PATH: it would install for Windows again. The system's own
// npm installs where only root may write; ~/.local/bin is on PATH too (Claude's installer uses it).
const UNIX = 'cd ~; case "$(command -v npm)" in ""|/mnt/[a-z]/*) echo "npm isn\'t installed there. Install Node.js first." >&2; exit 1;; esac; '
  + 'd=$(npm root -g); mkdir -p "$d" 2>/dev/null; [ -w "$d" ] || set -- --prefix "$HOME/.local"; exec npm install -g "$@" ' + PKG;

// → [{ id, text, distro? }]. A distro counts when a session can start in it.
function missing(env, platforms, platform) {
  const out = [];
  if (env && !env.error && !env.codex) out.push({ id: 'here', text: platform === 'win32' ? 'Windows' : 'this computer' });
  const wsl = (Array.isArray(platforms) ? platforms : []).filter((p) => p.kind === 'wsl' && p.ok && !(p.tools || {}).codex);
  for (const p of wsl) out.push({ id: p.id, distro: p.distro, text: wsl.length > 1 ? 'WSL (' + p.distro + ')' : 'WSL' });
  return out;
}

function command(place, platform) {
  if (place.distro) return ['wsl.exe', ['-d', place.distro, '--exec', 'bash', '-lc', UNIX]];   // the shell sessions start in
  return platform === 'win32' ? ['cmd.exe', ['/d', '/s', '/c', 'npm install -g ' + PKG]] : ['bash', ['-lc', UNIX]];
}

// npm's reason, without its prefixes and the pointer to its log
function reason(out) {
  const l = out.replace(/\x1b\[[0-9;?]*[A-Za-z]/g, '').replace(/\0/g, '').split(/[\r\n]+/)
    .map((x) => x.trim().replace(/^npm (error|ERR!)\s*/, '')).filter((x) => x && !/^(npm (warn|notice|WARN)|code |errno |syscall |path |A complete log)/.test(x));
  return (l.find((x) => /^Error: |EACCES|not recognized|isn't installed/.test(x)) || l.pop() || '').slice(0, 300);
}

function one(place, platform, spawn) {
  return new Promise((resolve) => {
    const [exe, args] = command(place, platform);
    let out = '', late = false, ended = false;
    const end = (error) => { if (!ended) { ended = true; clearTimeout(t); resolve({ text: place.text, error }); } };
    const c = spawn(exe, args, { cwd: os.homedir(), windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
    const t = setTimeout(() => { late = true; c.kill(); end('it took longer than 10 minutes'); }, TIMEOUT);
    for (const s of [c.stdout, c.stderr]) s.on('data', (b) => { out = (out + b).slice(-20000); });
    c.on('error', (e) => end(e.message));
    c.on('close', (code) => { if (!late) end(code === 0 ? null : reason(out) || 'npm ended with code ' + code); });
  });
}

// → [{ text, error|null }]
const install = (places, platform, spawn) => Promise.all(places.map((p) => one(p, platform, spawn || cp.spawn)));

module.exports = { missing, command, reason, install };
