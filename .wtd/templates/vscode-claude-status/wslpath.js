// WSL worktrees: their folder is seen from Windows as \\wsl.localhost\<distro>\…, but git and shells
// for them run inside the distro through wsl.exe (git over UNC is slow and breaks). Pure helpers so the
// command lines can be checked with plain node (check-wslpath.js).

const fs = require('fs');

// '\\wsl.localhost\Ubuntu\home\u\x' (also \\wsl$\, forward slashes) → { distro: 'Ubuntu', linux: '/home/u/x' }
function fromUnc(p) {
  const m = /^[\\/]{2}(?:\?[\\/]UNC[\\/])?(wsl\.localhost|wsl\$)[\\/]([^\\/]+)([\\/].*)?$/i.exec(String(p || ''));
  if (!m) return null;
  const linux = ('/' + (m[3] || '').replace(/\\/g, '/').replace(/^\/+/, '')).replace(/\/+$/, '') || '/';
  return { distro: m[2], linux };
}

// A worktree a Windows git made, seen from inside WSL: its .git names a C:/… folder that only a Windows
// git can follow. → its Windows path, else null
function windowsWorktree(wt) {
  const m = /^\/mnt\/([a-z])\/(.*)$/.exec(String(wt || ''));
  if (!m || process.platform === 'win32') return null;
  let t = ''; try { t = fs.readFileSync(wt + '/.git', 'utf8'); } catch { return null; }
  return /^gitdir: [A-Za-z]:/.test(t) ? m[1].toUpperCase() + ':/' + m[2] : null;
}

// Is it there? VS Code keeps extensions from reading \\wsl.localhost until its `security.allowedUNCHosts`
// setting names it. git still works then (it runs inside the distro), so a path it hides counts as there.
function there(p) {
  try { fs.statSync(p); return true; } catch (e) { return e.code === 'ERR_UNC_HOST_NOT_ALLOWED'; }
}
// → the host VS Code keeps us from reading, else null
function blocked(p) {
  try { fs.statSync(p); } catch (e) { if (e.code === 'ERR_UNC_HOST_NOT_ALLOWED') return /^[\\/]{2}([^\\/]+)/.exec(p)[1]; }
  return null;
}

// git in a worktree: `git -C <wt> …`, or `wsl.exe -d <distro> --cd <path> --exec git …` for a WSL one
function gitCommand(wt, args) {
  const w = fromUnc(wt);
  const win = !w && windowsWorktree(wt);
  if (win) return { cmd: 'git.exe', args: ['-C', win].concat(args) };
  if (!w) return { cmd: 'git', args: ['-C', wt].concat(args) };
  return { cmd: 'wsl.exe', args: ['-d', w.distro, '--cd', w.linux, '--exec', 'git'].concat(args) };
}

// the shell for a roster row's terminals: a login shell inside the distro for a WSL worktree, else null
function wslShell(row) {
  const m = /^wsl:(.+)$/.exec((row && row.platform) || '');
  if (!m || !row.wsl_path) return null;
  return { shellPath: 'wsl.exe', shellArgs: ['-d', m[1], '--cd', row.wsl_path] };
}

// a file of a WSL worktree as a Remote-WSL URI string (the caller falls back to the UNC file URI)
function remoteUri(fp) {
  const w = fromUnc(fp);
  return w ? 'vscode-remote://wsl+' + encodeURIComponent(w.distro) + w.linux.split('/').map(encodeURIComponent).join('/') : null;
}

// a distro user's home as Windows sees it, to open a folder dialog in
function home(distro, user) {
  return '\\\\wsl.localhost\\' + distro + (user === 'root' ? '\\root' : '\\home' + (user ? '\\' + user : ''));
}

module.exports = { there, blocked, home, fromUnc, windowsWorktree, gitCommand, wslShell, remoteUri };
