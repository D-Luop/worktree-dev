// Signing in to an account from Settings: the CLI's own login runs hidden with its browser opening turned
// off, its link is shown to open (or copy) anywhere, and the code the site gives back is pasted here.
// Parsing and browser detection are plain functions, checked with plain node (check-login.js).

const cp = require('child_process');
const fs = require('fs');
const path = require('path');
const { key: accountKey } = require('./accountsides.js');

// terminal links (OSC 8, which repeat the URL) and colours
const plain = (s) => String(s || '').replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '').replace(/\x1b\[[0-9;?]*[A-Za-z]/g, '');

// what the CLI has printed so far → { url, code? }: `code` is one to type into the site (Codex)
function parse(provider, text) {
  const t = plain(text);
  // a URL is whole only once something follows it
  const url = (/https:\/\/[^\s"'<>]+(?=\s)/.exec(t) || [])[0] || null;
  if (provider !== 'codex') return { url };
  return { url, code: (/one-time code[^\n]*\n\s*(\S+)\s/.exec(t) || [])[1] || null };
}

// the CLI's last complaint, without its prompts
function lastError(text) {
  return plain(text).split(/[\r\n]+/).map((l) => l.trim().replace(/^(Couldn't log in|Error|error): /, '')).filter(Boolean).pop() || '';
}

const CHROMIUM = [
  { id: 'chrome', name: 'Chrome', exe: 'Google/Chrome/Application/chrome.exe', data: 'Google/Chrome/User Data', bin: ['google-chrome', 'google-chrome-stable'], secret: '--incognito', secretName: 'incognito' },
  { id: 'edge', name: 'Edge', exe: 'Microsoft/Edge/Application/msedge.exe', data: 'Microsoft/Edge/User Data', bin: ['microsoft-edge'], secret: '--inprivate', secretName: 'InPrivate' },
  { id: 'brave', name: 'Brave', exe: 'BraveSoftware/Brave-Browser/Application/brave.exe', data: 'BraveSoftware/Brave-Browser/User Data', bin: ['brave-browser'], secret: '--incognito', secretName: 'private' },
  { id: 'vivaldi', name: 'Vivaldi', exe: 'Vivaldi/Application/vivaldi.exe', data: 'Vivaldi/User Data', bin: ['vivaldi'], secret: '--incognito', secretName: 'private' },
  { id: 'chromium', name: 'Chromium', bin: ['chromium', 'chromium-browser'], secret: '--incognito', secretName: 'incognito' },
];
const FIREFOX = { id: 'firefox', name: 'Firefox', exe: 'Mozilla Firefox/firefox.exe', bin: ['firefox'], secret: '-private-window', secretName: 'private' };

// a Chromium browser's profiles, from its `Local State` file → [{ dir, name }]
function profiles(localState) {
  try {
    const c = JSON.parse(localState).profile.info_cache;
    return Object.keys(c).map((dir) => ({ dir, name: [c[dir].name, c[dir].user_name].filter(Boolean).join(' · ') || dir }));
  } catch { return []; }
}

// Places a link can be opened: [{ id, label, exe, args }] (the URL goes last).
// `win`: Windows' folders as this side sees them ({ programs: […], local }), or null; `dirs`: PATH
function places(win, dirs, read, exists) {
  const out = [];
  for (const b of CHROMIUM.concat(FIREFOX)) {
    const roots = win && b.exe ? win.programs.concat(win.local || []) : [];
    const exe = roots.map((r) => path.posix.join(r.replace(/\\/g, '/'), b.exe)).find(exists)
      || (win && win.only ? null : b.bin.flatMap((n) => dirs.map((d) => path.posix.join(d, n))).find(exists));
    if (!exe) continue;
    const ps = win && win.local && b.data ? profiles(read(path.posix.join(win.local.replace(/\\/g, '/'), b.data, 'Local State'))) : [];
    if (ps.length > 1) for (const p of ps) out.push({ id: b.id + ':' + p.dir, label: b.name + ' — ' + p.name, exe, args: ['--profile-directory=' + p.dir] });
    else out.push({ id: b.id, label: b.name, exe, args: [] });
    out.push({ id: b.id + ':private', label: b.name + ' (' + b.secretName + ' window)', exe, args: [b.secret] });
  }
  return out;
}

const quiet = (f, d) => { try { return f(); } catch { return d; } };

// Windows' folders from Windows itself or from a distro
function windowsFolders() {
  if (process.platform === 'win32') {
    const e = process.env;
    return Promise.resolve({ only: true, programs: [e.ProgramFiles, e['ProgramFiles(x86)']].filter(Boolean), local: e.LOCALAPPDATA });
  }
  if (process.platform !== 'linux' || !fs.existsSync('/mnt/c/Windows/System32/cmd.exe')) return Promise.resolve(null);
  return new Promise((resolve) => cp.execFile('/mnt/c/Windows/System32/cmd.exe', ['/d', '/c', 'echo %LOCALAPPDATA%'], { cwd: '/mnt/c', timeout: 5000 }, (e, so) => {
    const m = /^([A-Za-z]):\\(.+)$/.exec(String(so || '').trim());
    resolve({ programs: ['/mnt/c/Program Files', '/mnt/c/Program Files (x86)'], local: m ? '/mnt/' + m[1].toLowerCase() + '/' + m[2].replace(/\\/g, '/') : null });
  }));
}

async function installedPlaces() {
  const dirs = process.platform === 'win32' ? [] : (process.env.PATH || '').split(':').filter((d) => d && !d.startsWith('/mnt/'));
  return places(await windowsFolders(), dirs, (f) => quiet(() => fs.readFileSync(f, 'utf8'), ''), (f) => quiet(() => fs.statSync(f).isFile(), false));
}

// The sign-ins under way, one per account. `post({ key, state, … })` tells the page:
// starting → ready (url, code?) → checking → done | failed (error)
class Logins {
  // deps: { command(provider, name, peer) → [exe, args], post(m), openDefault(url), copy(text), done() }
  constructor(deps) { this.d = deps; this.runs = new Map(); this.places = null; }

  // `peer`: the linked install to sign in on, '' = here
  async start(provider, name, peer) {
    const key = accountKey(provider, name, peer);
    this.cancel(key);
    const run = { provider, text: '', since: 0, state: 'starting' };
    this.runs.set(key, run);
    const say = (state, more) => { if (this.runs.get(key) !== run) return; run.state = state; this.d.post(Object.assign({ type: 'login', key, state }, more)); };
    this.places = this.places || installedPlaces().catch(() => []);
    say('starting');
    const places = (await this.places).map((p) => ({ id: p.id, label: p.label }));
    if (this.runs.get(key) !== run) return;
    const [exe, args] = this.d.command(provider, name, peer);
    const p = cp.spawn(exe, args, { windowsHide: true, env: Object.assign({}, process.env, { WTD_WORKTREE: '', CLAUDECODE: '' }) });
    run.p = p;
    const ready = (error) => say('ready', { url: run.url, code: run.code, error, places });
    const heard = (b) => {
      run.text += b;
      if (!run.url || (provider === 'codex' && !run.code)) {
        const got = parse(provider, run.text);
        run.url = got.url; run.code = got.code;
        if (run.url && (provider !== 'codex' || run.code)) ready();
      }
    };
    p.stdout.on('data', heard);
    // after a code was sent: what's wrong with it. It may still take another one.
    p.stderr.on('data', (b) => { heard(b); if (run.state === 'checking') setTimeout(() => { if (run.state === 'checking' && !run.over) ready(lastError(run.text.slice(run.since))); }, 400); });
    p.stdin.on('error', () => {});
    p.on('error', (e) => { say('failed', { error: e.message }); this.runs.delete(key); });
    p.on('close', (code) => {
      run.over = true;
      if (this.runs.get(key) !== run) return;
      if (code === 0) { say('done'); this.d.done(); }
      else say('failed', { error: lastError(run.text.slice(run.since)) || 'The sign-in stopped (exit ' + code + ').' });
      this.runs.delete(key);
    });
  }

  code(key, text) {
    const run = this.runs.get(key), code = String(text || '').replace(/\s+/g, '');
    if (!run || !run.p || !code) return;
    run.state = 'checking'; run.since = run.text.length;
    this.d.post({ type: 'login', key, state: 'checking' });
    run.p.stdin.write(code + '\n');
  }

  // the link always comes from the CLI, never from the page
  async open(key, place) {
    const url = (this.runs.get(key) || {}).url;
    if (!url) return;
    if (place === 'copy') return this.d.copy(url);
    const p = (await this.places).find((x) => x.id === place);
    if (!p) return this.d.openDefault(url);
    const c = cp.spawn(p.exe, p.args.concat(url), { detached: true, stdio: 'ignore' });
    c.on('error', () => this.d.openDefault(url));
    c.unref();
  }

  cancel(key) {
    const run = this.runs.get(key);
    this.runs.delete(key);
    if (!run || !run.p || run.over) return;
    if (process.platform === 'win32') cp.execFile('taskkill', ['/T', '/F', '/PID', String(run.p.pid)], { windowsHide: true }, () => {});
    else run.p.kill();
  }

  dispose() { for (const k of [...this.runs.keys()]) this.cancel(k); }
}

module.exports = { plain, parse, lastError, profiles, places, installedPlaces, Logins };
