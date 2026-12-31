// Opens files of a WSL worktree in VS Code. It keeps file access to \\wsl.localhost blocked until a setting
// allows it, and vscode-remote:// addresses only work in a window connected to WSL. So these files get an
// address of our own, read and saved inside the distro through wsl.exe.
const vscode = require('vscode');
const path = require('path');
const wsl = require('./wslpath.js');
const { run } = require('./gitrun.js');

const SCHEME = 'wtd-wsl' + (require('./package.json').wtdInstance ? '-' + String(require('./package.json').wtdInstance).toLowerCase().replace(/[^a-z0-9]/g, '') : '');   // one per install
const POLL_MS = 4000;

const STAT = 'for f; do if [ -e "$f" ]; then stat -L -c "%F|%s|%Y" -- "$f" || echo "!"; else echo "-"; fi; done';
const LIST = 'cd -- "$1" && for f in * .[!.]*; do [ -e "$f" ] && { [ -d "$f" ] && printf "d%s\\0" "$f" || printf "f%s\\0" "$f"; }; done; :';
// the new text arrives whole before the file is touched; written in place, so its mode and links stay
const SAVE = 't=$(mktemp) && trap \'rm -f "$t"\' EXIT && cat >"$t" && [ "$(($(wc -c <"$t")))" = "$2" ] && cat "$t" >"$1"';

// paths: /<distro>/<path in it> (VS Code lowercases a host name)
const split = (uri) => { const m = /^\/([^/]+)(\/.*)?$/.exec(uri.path); if (!m) throw vscode.FileSystemError.FileNotFound(uri); return { distro: m[1], file: m[2] || '/' }; };
async function sh(distro, script, args, o) {
  const r = await run('wsl.exe', ['-d', distro, '--cd', '/', '--exec', 'sh', '-c', script, 'sh'].concat(args), Object.assign({ again: true }, o));
  if (r.error) throw vscode.FileSystemError.Unavailable(r.killed ? 'WSL took too long to answer' : r.error);
  return r.out;
}
// a line of STAT → a FileStat, null when it isn't there
function parseStat(line) {
  const m = /^(.*)\|(\d+)\|(\d+)$/.exec(line); if (!m) return null;
  return { type: m[1] === 'directory' ? vscode.FileType.Directory : vscode.FileType.File, size: +m[2], mtime: m[3] * 1000, ctime: 0 };
}

class WslFiles {
  constructor() {
    this._ev = new vscode.EventEmitter(); this.onDidChangeFile = this._ev.event;
    this._watched = new Map();   // uri string → { uri, n, sig }
  }
  async stat(uri) {
    const { distro, file } = split(uri), s = parseStat((await sh(distro, STAT, [file])).toString('utf8').trim());
    if (!s) throw vscode.FileSystemError.FileNotFound(uri);
    return s;
  }
  async readFile(uri) {
    const { distro, file } = split(uri);
    return new Uint8Array(await sh(distro, 'cat -- "$1"', [file], { maxBuffer: 256 * 1024 * 1024, timeout: 60000 }));
  }
  async readDirectory(uri) {
    const { distro, file } = split(uri);
    return (await sh(distro, LIST, [file])).toString('utf8').split('\0').filter(Boolean).map((l) => [l.slice(1), l[0] === 'd' ? vscode.FileType.Directory : vscode.FileType.File]);
  }
  async writeFile(uri, content, o) {
    const { distro, file } = split(uri);
    const there = await this.stat(uri).then(() => true, (e) => { if (e.code === 'FileNotFound') return false; throw e; });
    if (!there && !o.create) throw vscode.FileSystemError.FileNotFound(uri);
    if (there && o.create && !o.overwrite) throw vscode.FileSystemError.FileExists(uri);
    await sh(distro, SAVE, [file, String(content.length)], { again: false, input: Buffer.from(content), timeout: 60000 });   // never twice at once
    const w = this._watched.get(uri.toString()); if (w) w.sig = null;
    this._ev.fire([{ type: vscode.FileChangeType.Changed, uri }]);
  }
  _no(uri) { throw vscode.FileSystemError.NoPermissions(uri); }
  createDirectory(uri) { this._no(uri); }
  delete(uri) { this._no(uri); }
  rename(uri) { this._no(uri); }

  // there are no change notifications from the distro: look at the open files now and then
  watch(uri) {
    const k = uri.toString(), w = this._watched.get(k) || { uri, n: 0, sig: null };
    w.n++; this._watched.set(k, w);
    if (!this._timer) this._timer = setInterval(() => this._poll().catch(() => {}), POLL_MS);
    let done = false;
    return new vscode.Disposable(() => {
      if (done) return; done = true;
      if (!--w.n) this._watched.delete(k);
      if (!this._watched.size) this.dispose();
    });
  }
  async _poll() {
    if (this._polling || !vscode.window.state.focused) return;
    this._polling = true;
    try {
      const by = new Map();
      for (const w of this._watched.values()) { const { distro, file } = split(w.uri); if (!by.has(distro)) by.set(distro, []); by.get(distro).push({ w, file }); }
      for (const [distro, list] of by) {
        const lines = (await sh(distro, STAT, list.map((x) => x.file))).toString('utf8').split('\n');
        list.forEach(({ w }, i) => {
          const sig = lines[i], was = w.sig; if (!sig || sig === '!') return;
          w.sig = sig;
          if (was && was !== sig) this._ev.fire([{ type: sig === '-' ? vscode.FileChangeType.Deleted : was === '-' ? vscode.FileChangeType.Created : vscode.FileChangeType.Changed, uri: w.uri }]);
        });
      }
    } finally { this._polling = false; }
  }
  dispose() { clearInterval(this._timer); this._timer = null; }
}

// the address to open a worktree's file with
function fileUri(fp) {
  const w = wsl.fromUnc(fp);
  return w && wsl.blocked(fp) ? vscode.Uri.from({ scheme: SCHEME, path: path.posix.join('/', w.distro, w.linux) }) : vscode.Uri.file(fp);
}
function register(context) {
  const p = new WslFiles();
  context.subscriptions.push(p, vscode.workspace.registerFileSystemProvider(SCHEME, p, { isCaseSensitive: true }));
}

module.exports = { fileUri, register, WslFiles, SCHEME };
