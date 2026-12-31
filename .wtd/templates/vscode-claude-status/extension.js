const vscode = require('vscode');
const fs = require('fs');
const os = require('os');
const path = require('path');
const cp = require('child_process');
const { GitView } = require('./gitview.js');   // the native Worktree Changes tree + diffs
const pvs = require('./previews.js');
const { ChangesPanel } = require('./changespanel.js');   // the commits/diff view in the right sidebar
const { SettingsPanel, wtdStream } = require('./settings.js');   // the WorkTreeDev Settings editor tab
const pi = require('./pickicons.js');     // New Session: coloured icons
const ns = require('./newsession.js');   // New Session: pasted tickets and repo URLs
const { ResourcesPanel } = require('./resources.js'); // per-session CPU / memory / disk editor tab
const { Boards } = require('./boards.js');   // roster sections from GitHub projects
const peers = require('./peers.js');
const { SharedShells } = require('./sharedshell.js');
const openreq = require('./openreq.js');
const wslfs = require('./wslfs.js');                  // files of a WSL worktree in the editor
const { Costs } = require('./costs.js');            // token cost per worktree
const termlog = require('./termlog.js');   // the session shell, recorded for `wtd term`
const wsl = require('./wslpath.js');   // WSL worktrees: git and shells through wsl.exe

const STATUS_FILE = '.claude-status';
const HOME = os.homedir();
const RATE_FILE = path.join(HOME, '.claude', 'rate-limits.json');   // statusline-written fallback
const CREDS = path.join(HOME, '.claude', '.credentials.json');      // OAuth token for the live fetch
const CLAUDE_JSON = path.join(HOME, '.claude.json');                // account email
let TESTS_FLAG = path.join(HOME, '.config', 'wtd', 'exclude-tests');  // present = exclude test files from diffs
// The dev root (the dir holding .wtd/ + worktrees/ + repos/) is normally ~/dev, but the tree is
// RELOCATABLE — install.sh renders __DEV__ into the hooks for wherever it actually lives. This
// extension ships as a prebuilt .vsix, so it can't be render-substituted; instead it discovers the
// root at runtime (see resolveDevRoot, called from activate). Initialized to the canonical ~/dev so
// these are always defined; activate() overwrites them once the workspace is known.
let DEV = path.join(HOME, 'dev');
let WTD = path.join(DEV, '.wtd');

// A dir is a worktree-dev base iff it contains a .wtd/ dir.
const DEV_ROOT_PIN = path.join(HOME, '.config', 'wtd', 'dev-root');  // install-written absolute path
// A side-by-side install (`wtd setup --isolated <name>`): <dev>/.wtd/isolated holds its name. Its
// extension is built with that name as `wtdInstance` and only works in windows opened on that dev root;
// the regular extension never picks an isolated root up.
const INSTANCE = require('./package.json').wtdInstance || '';
function isolatedName(d) { try { return fs.readFileSync(path.join(d, '.wtd', 'isolated'), 'utf8').trim(); } catch { return ''; } }
function isDevRoot(d) { try { return !!d && fs.existsSync(path.join(d, '.wtd')) && isolatedName(d) === INSTANCE; } catch { return false; } }

// Resolve the dev base. The tree is relocatable and the shipped .vsix can't be render-substituted,
// so we find it at runtime, most-authoritative first:
//   1. a WTD_DEV env override (as in wtd.exe — e.g. a test fleet);
//   2. the install-written pin file (location-independent — works even with no relevant folder open);
//   3. discovery from the open folders — each folder, its ANCESTORS (opened on a worktree) and its
//      immediate CHILDREN (opened on the base's parent, e.g. D:\Projects\Dev);
//   4. the canonical ~/dev.
function resolveDevRoot() {
  if (!INSTANCE && isDevRoot(process.env.WTD_DEV)) return process.env.WTD_DEV;
  if (!INSTANCE) try { const p = fs.readFileSync(DEV_ROOT_PIN, 'utf8').trim(); if (isDevRoot(p)) return p; } catch {}
  for (const start of (vscode.workspace.workspaceFolders || []).map((f) => f.uri.fsPath)) {
    let d = start;
    for (let i = 0; i < 8; i++) {                       // climb toward the filesystem root
      if (isDevRoot(d)) return d;
      const up = path.dirname(d);
      if (up === d) break;                              // reached the root
      d = up;
    }
    try {                                               // opened one level above the base
      for (const e of fs.readdirSync(start, { withFileTypes: true }))
        if (e.isDirectory() && isDevRoot(path.join(start, e.name))) return path.join(start, e.name);
    } catch {}
  }
  return INSTANCE ? null : path.join(HOME, 'dev');
}

// (re)compute DEV/WTD from the current workspace
// false: this window isn't on the isolated install this extension belongs to
function refreshDevRoot() {
  const dev = resolveDevRoot();
  if (!dev) return false;
  DEV = dev;
  WTD = path.join(DEV, '.wtd');
  WTD_EXE = null;
  if (INSTANCE) TESTS_FLAG = path.join(WTD, 'state', 'exclude-tests');
  return true;
}
const IS_WIN = process.platform === 'win32';
const PASTE_IMAGE_EXTS = ['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp'];
const ASST_NAME = 'assistant';   // the reserved terminal name of the pinned fleet-management session
const TERM_NAME = 'terminal';    // the reserved name of the pinned plain shell row (above assistant)
const FOCUS_DELAY_MS = 60;       // lets the clicked webview finish taking focus before we move it
// The shell each worktree terminal runs. On Windows that's Git Bash (so the .wtd bash scripts run);
// elsewhere /bin/bash. On Windows `agent` runs claude directly in this terminal (no tmux); on Unix it
// runs `tmux attach`, so the terminal hosts the tmux session either way.
function bashShell() {
  if (!IS_WIN) return '/bin/bash';
  for (const c of ['C:\\Program Files\\Git\\bin\\bash.exe', 'C:\\Program Files (x86)\\Git\\bin\\bash.exe',
                   path.join(HOME, 'scoop', 'apps', 'git', 'current', 'bin', 'bash.exe')]) {
    try { if (fs.existsSync(c)) return c; } catch {}
  }
  return 'bash.exe';
}

// TEMP diagnostic: append a line to .wtd/state/open-debug.log so we can see exactly what the open path
// does at click time (which branch, terminal name/liveness, the full terminal list). Remove once fixed.
function _dbg(msg) {
  try { fs.appendFileSync(path.join(WTD, 'state', 'open-debug.log'), new Date().toISOString() + ' ' + msg + '\n'); } catch {}
}
function _termDump() {
  try { return vscode.window.terminals.map((x) => x.name + ':' + (x.exitStatus === undefined ? 'live' : 'dead')).join(' | '); }
  catch (e) { return 'ERR ' + (e && e.message); }
}

// The name a terminal was CREATED with. Terminal.name tracks the tab title, and Claude Code rewrites
// that title as it works ("✳ Thinking…"), so matching a session by t.name silently stops working the
// moment its agent starts — the roster then can't find, focus, reap, or highlight it. creationOptions
// is fixed at creation, so it's the stable identity. A reload-revived terminal comes back WITHOUT
// creationOptions, and its title can match any worktree (a row then focuses the wrong tab forever), so
// the creation name is also recorded by process id — the pty process outlives a reload. Terminals we
// didn't create have no name.
const _termPid = new WeakMap();   // Terminal -> processId
let _pidNames = {};               // processId -> creation name (workspaceState, survives reloads)
let _pidStore = null;
let _termsReady = null;           // resolves once the open terminals' pids are known
function termName(t) {
  if (!t) return '';
  try { const n = t.creationOptions && t.creationOptions.name; if (n) return n; } catch {}
  const pid = _termPid.get(t);
  return (pid && _pidNames[pid]) || '';
}
function trackTerminal(t) {
  return Promise.resolve(t.processId).then((pid) => {
    if (!pid) return;
    _termPid.set(t, pid);
    let n; try { n = t.creationOptions && t.creationOptions.name; } catch {}
    if (n && _pidNames[pid] !== n) { _pidNames[pid] = n; if (_pidStore) _pidStore.update(PID_NAMES_KEY, _pidNames); }
  }, () => {});
}
const PID_NAMES_KEY = 'claudeStatus.terminalNamesByPid';
// load the recorded names, resolve every open terminal, and forget pids no terminal holds any more
function initTerminalNames(context) {
  _pidStore = context.workspaceState;
  _pidNames = Object.assign({}, _pidStore.get(PID_NAMES_KEY, {}));
  context.subscriptions.push(vscode.window.onDidOpenTerminal(trackTerminal));
  const all = Promise.all(vscode.window.terminals.map(trackTerminal)).then(() => {
    const live = new Set(vscode.window.terminals.map((t) => String(_termPid.get(t))));
    for (const pid of Object.keys(_pidNames)) if (!live.has(pid)) delete _pidNames[pid];
    _pidStore.update(PID_NAMES_KEY, _pidNames);
  });
  const settle = new Promise((r) => setTimeout(r, 3000));   // a processId that never resolves can't block opening
  _termsReady = Promise.race([all, settle]).then(() => { _termsReady = null; });
}

// Dispose any terminals with this name whose process has already exited (exitStatus set). A window
// reload revives editor terminal tabs but not their agent/claude process, leaving dead tabs behind;
// reaping them before re-launching keeps a stale dead tab from shadowing (or being focused instead of)
// a fresh live session — the "clicking a stopped worktree does nothing" symptom.
function disposeDeadTerminals(name) {
  for (const x of vscode.window.terminals)
    if (termName(x) === name && x.exitStatus !== undefined) { try { x.dispose(); } catch {} }
}

// Slugs registered in .wtd/repos.tsv (first tab-separated field of each non-comment line). Lets the
// roster tell a known repo from a brand-new one when you launch an agent with a slug it's never seen.
function registeredSlugs() {
  try {
    return fs.readFileSync(path.join(WTD, 'repos.tsv'), 'utf8')
      .split('\n').map((l) => l.trim()).filter((l) => l && l[0] !== '#')
      .map((l) => l.split('\t')[0]).filter(Boolean);
  } catch { return []; }
}

const LOCAL_BIN = path.join(HOME, '.local', 'bin');
// env for the bash terminals we open (sessions, assistant, dev shell): the wtd commands live in
// ~/.local/bin, which a fresh Git Bash login shell doesn't have on PATH unless the user's profile adds it.
function wtdTermEnv(slug) {
  const pk = Object.keys(process.env).find((k) => k.toUpperCase() === 'PATH') || 'PATH';
  // your own tools (.wtd/custom/tools, and the repo's) come first, like in the session itself
  const custom = [path.join(WTD, 'custom', 'tools')].concat(slug ? [path.join(WTD, 'custom', 'repos', slug, 'tools')] : [])
    .filter((d) => { try { return fs.statSync(d).isDirectory(); } catch { return false; } });
  return { [pk]: custom.concat([INSTANCE ? path.join(WTD, 'commands') : LOCAL_BIN, process.env[pk] || '']).join(path.delimiter) };
}

// --- wtd daemon (v2) -------------------------------------------------------------------------------
// When wtd.exe is installed, the daemon owns all background work (status, git state, usage, metrics)
// and pushes changes over a named pipe; the panel just renders them. Without it, the legacy
// in-extension scanning below is used.
const net = require('net');
// Installed, wtd.exe lives in the program dir (%LOCALAPPDATA%\WorkTreeDev\current\bin); a contributor
// checkout without one (or with WTD_DEV_SOURCE=1) runs <dev>/.wtd/bin/wtd.exe — the dev mode of paths.rs.
const PROGRAM_DIR_PIN = path.join(HOME, '.config', 'wtd', 'program-dir');
let WTD_EXE = null;   // resolved once per dev root (see refreshDevRoot)
const EXE = IS_WIN ? 'wtd.exe' : 'wtd';
function programExe(dir) { return dir ? path.join(dir, 'current', 'bin', EXE) : null; }
function resolveWtdExe() {
  const has = (p) => { try { return !!p && fs.existsSync(p); } catch { return false; } };
  const devExe = path.join(WTD, 'bin', EXE);
  if ((INSTANCE || process.env.WTD_DEV_SOURCE === '1') && has(devExe)) return devExe;
  const pinned = [process.env.WTD_PROGRAM_DIR];
  try { pinned.push(fs.readFileSync(PROGRAM_DIR_PIN, 'utf8').trim()); } catch {}
  for (const d of pinned) if (has(programExe(d))) return programExe(d);
  if (has(devExe)) {
    try {   // the checkout's exe knows where the program dir is, even a non-default one
      const v = JSON.parse(cp.execFileSync(devExe, ['version'], { timeout: 3000, windowsHide: true, encoding: 'utf8' }));
      if (has(programExe(v.program_dir))) return programExe(v.program_dir);
    } catch {}
  }
  const def = programExe(IS_WIN ? process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, 'WorkTreeDev') : path.join(HOME, '.local', 'share', 'worktree-dev'));
  return has(def) ? def : devExe;
}
function wtdExe() { return WTD_EXE || (WTD_EXE = resolveWtdExe()); }
// run `wtd <args…>` (no shell); cb(err, stdout, stderr)
function wtdRun(args, opts, cb) {
  try { return cp.execFile(wtdExe(), args, Object.assign({ windowsHide: true }, opts || {}), cb || (() => {})); }
  catch (e) { (cb || (() => {}))(e, '', ''); }
}
function daemonInstalled() { try { return fs.existsSync(wtdExe()); } catch { return false; } }
function pipePath() {   // mirrors paths::pipe_name
  const name = process.env.WTD_PIPE || (INSTANCE && 'wtd-' + INSTANCE);
  if (!IS_WIN) return path.join(HOME, '.local', 'state', 'wtd', (name || 'wtd') + '.sock');
  if (name) return '\\\\.\\pipe\\' + name;   // a test daemon (see paths.rs)
  const u = (process.env.USERNAME || process.env.USER || 'user').replace(/[^A-Za-z0-9_-]/g, '_');
  return '\\\\.\\pipe\\wtd-' + u;
}


// A `working` row the daemon can't watch (no hosted session) with no hook for this long may be a turn that
// ended without a Stop: show it as unsure rather than spinning. Seconds quiet, or 0.
const QUIET_WORKING = 600;
function quietFor(w) {
  if (w.status !== 'working' || w.hosted || !w.last_activity) return 0;
  const s = Math.floor(Date.now() / 1000) - w.last_activity;
  return s >= QUIET_WORKING ? s : 0;
}

// activeTerminal is the terminal shown last, which needn't be the focused one: the shell under a session is
// revealed without taking the focus. With an editor-area terminal focused, the active editor tab names it.
function focusedTerminal(args) {
  const active = vscode.window.activeTerminal;
  if (!args || !args.editor) return active;
  const tab = vscode.window.tabGroups.activeTabGroup.activeTab;
  if (!tab || !(tab.input instanceof vscode.TabInputTerminal)) return active;
  if (active && active.name === tab.label) return active;
  return vscode.window.terminals.find((t) => t.name === tab.label && t.exitStatus === undefined) || active;
}

class DaemonClient {
  constructor(onChange) {
    this.onChange = onChange;   // (kind) => void   kind: 'daemon' | 'fleet' | 'accounts' | 'metrics'
    this.running = false;
    this.wts = new Map();       // id → Worktree (see wtd-core model.rs)
    this.accounts = [];
    this.metrics = null;
    this.groups = [];     // user-defined roster groups, in display order
    this.peers = [];      // other daemons whose worktrees are shown here
    this.messages = [];   // agent messages still in flight (pending approval / queued)
    this.update = null;   // `wtd update status` (installed builds: available / staged / applied)
    this.wantMetrics = false;   // the daemon samples resources only while a client asks for them
    this._sock = null; this._buf = ''; this._pending = new Map(); this._next = 1; this._retry = null; this._stopped = false;
  }
  start() { this._stopped = false; this._connect(); }
  dispose() { this._stopped = true; clearTimeout(this._retry); if (this._sock) this._sock.destroy(); }

  _connect() {
    if (this._sock || this._stopped) return;
    const s = net.connect(pipePath());
    this._sock = s;
    s.setEncoding('utf8');
    s.on('connect', () => {
      this.running = true;
      this._send('hello', { client: 'vscode', protocol: 1 });
      this._send('subscribe', { metrics: this.wantMetrics || !!this._legacyMetrics });
      this.request('update.status').then((u) => { this.update = u; this.onChange('update'); }).catch(() => {});   // an older daemon has no updater
      this.onChange('daemon');
    });
    s.on('data', (d) => {
      this._buf += d;
      let i;
      while ((i = this._buf.indexOf('\n')) >= 0) {
        const line = this._buf.slice(0, i); this._buf = this._buf.slice(i + 1);
        if (line.trim()) { try { this._line(JSON.parse(line)); } catch (e) { _dbg('daemon line: ' + e.message); } }
      }
    });
    const down = () => {
      if (this._sock !== s) return;
      this._sock = null; this._buf = '';
      for (const [, p] of this._pending) p.reject(new Error('daemon disconnected'));
      this._pending.clear();
      const was = this.running; this.running = false;
      if (was) this.onChange('daemon');
      if (this.messages.length) { this.messages = []; this.onChange('messages'); }   // the next snapshot brings them back
      clearTimeout(this._retry);
      // a failed open on a missing pipe costs microseconds — no process is spawned
      if (!this._stopped) this._retry = setTimeout(() => this._connect(), 2000);
    };
    s.on('error', down); s.on('close', down);
  }

  watchMetrics(on) {
    if (on === this.wantMetrics) return;
    this.wantMetrics = on;
    if (!this._sock || !this.running || this._legacyMetrics) return;
    // a daemon from before metrics.watch: reconnect with metrics always on, as it used to be
    this.request('metrics.watch', { on }).catch((e) => {
      if (!/unknown|method/i.test(e.message)) return;
      this._legacyMetrics = true;
      if (this._sock) this._sock.destroy();
    });
  }

  _send(method, params) {
    const id = this._next++;
    if (this._sock) this._sock.write(JSON.stringify({ id, method, params: params || {} }) + '\n');
    return id;
  }

  request(method, params) {
    return new Promise((resolve, reject) => {
      if (!this._sock || !this.running) return reject(new Error('daemon not running'));
      const id = this._send(method, params);
      this._pending.set(id, { resolve, reject });
    });
  }

  _line(m) {
    if (m.id !== undefined && ('result' in m || 'error' in m)) {
      const p = this._pending.get(m.id); if (!p) return;
      this._pending.delete(m.id);
      if (m.error) p.reject(new Error(m.error)); else p.resolve(m.result);
      return;
    }
    switch (m.event) {
      case 'snapshot':
        this.wts = new Map((m.snapshot.worktrees || []).map((w) => [w.id, w]));
        this.accounts = m.snapshot.accounts || [];
        this.metrics = m.snapshot.metrics || null;
        this.groups = m.snapshot.groups || [];
        this.messages = m.snapshot.messages || [];
        this.peers = m.snapshot.peers || [];
        // one failing listener must not swallow the rest: 'messages' drives the approval cues
        for (const k of ['messages', 'fleet', 'accounts', 'metrics']) { try { this.onChange(k); } catch (e) { _dbg('snapshot ' + k + ': ' + (e && e.stack || e)); } }
        break;
      case 'upsert': {
        const prev = this.wts.get(m.worktree.id);
        this.wts.set(m.worktree.id, m.worktree);
        this.onChange('fleet', m.worktree, prev);
        break;
      }
      case 'remove': this.wts.delete(m.id); this.onChange('fleet'); break;
      case 'started': this.onChange('started', m); break;
      case 'release': this.onChange('release', this.wts.get(m.id) || { id: m.id }); break;
      case 'accounts': this.accounts = m.accounts || []; this.onChange('accounts'); break;
      case 'metrics': this.metrics = m.metrics; this.onChange('metrics'); break;
      case 'groups': this.groups = m.groups || []; this.onChange('fleet'); break;
      case 'messages': this.messages = m.messages || []; this.onChange('messages'); break;
      case 'peers': this.peers = m.peers || []; this.onChange('peers'); break;
      case 'update': this.update = m.update; this.onChange('update'); break;
      case 'shutdown': break;   // the pipe closes next → 'daemon' change
    }
  }
}

class ClaudeStatusProvider {
  constructor() {
    this._onDidChange = new vscode.EventEmitter();
    this.onDidChangeFileDecorations = this._onDidChange.event;
  }

  provideFileDecoration(uri) {
    let stat;
    try { stat = fs.statSync(uri.fsPath); } catch { return; }
    if (!stat.isDirectory()) return;

    let content;
    try { content = fs.readFileSync(path.join(uri.fsPath, STATUS_FILE), 'utf8').trim(); }
    catch { return; }

    if (content === 'working')   return new vscode.FileDecoration('◐', 'Claude working',       new vscode.ThemeColor('claudeStatus.working'));
    if (content === 'input')     return new vscode.FileDecoration('!', 'Your turn',             new vscode.ThemeColor('claudeStatus.input'));
    if (content === 'limited')   return new vscode.FileDecoration('⚠', 'Usage limit — waiting for reset', new vscode.ThemeColor('claudeStatus.limited'));
    if (content === 'reviewing') return new vscode.FileDecoration('⋯', 'Waiting on review',     new vscode.ThemeColor('claudeStatus.reviewing'));
    if (content === 'pr')        return new vscode.FileDecoration('◆', 'PR ready',              new vscode.ThemeColor('claudeStatus.pr'));
    if (content === 'done')      return new vscode.FileDecoration('✓', 'Done',                  new vscode.ThemeColor('claudeStatus.done'));
    if (content === 'merged')    return new vscode.FileDecoration('✓', 'Merged',                new vscode.ThemeColor('claudeStatus.merged'));
    if (content === 'stopped')   return new vscode.FileDecoration('○', 'Stopped (no session)',  new vscode.ThemeColor('claudeStatus.stopped'));
    return;
  }

  refresh(uri) { this._onDidChange.fire(uri); }
}

function shq(s) { return "'" + String(s).replace(/'/g, "'\\''") + "'"; }

// "Dev workflow summary" Explorer panel: the Claude session-limit bars (+ active account email) on
// top, then a live fleet roster of worktrees (status glyph + git state) you can click to open, plus
// a "+ agent" launcher.
class DevSummaryProvider {
  constructor() {
    this.view = null; this.limTimer = null; this.rosTimer = null; this._tick = null; this._lastUsage = {};
    this._postAll = null;         // set in resolveWebviewView; replayed on the webview's 'ready' handshake
    this._terms = new Map();      // worktree key -> Terminal we opened (to focus instead of duplicate)
    this._shells = new Map();     // worktree key -> its plain shell terminal (bottom-left group)
    this._shownShell = null;      // key of the shell currently revealed there
    this._lastStatus = {};        // worktree key -> last status seen (to detect transitions)
    this._unread = {};            // worktree key -> true when it flipped to "your turn" and not yet opened
    this._current = null;         // the Terminal of the worktree session currently focused (marked in roster)
    this._asstTerm = null;        // the pinned assistant session's Terminal (focus instead of duplicate)
    this._term = null;            // the pinned plain terminal's Terminal (focus instead of duplicate)
    this._preview = {};           // roster key -> its previews (previews.js scan)
  }
  // a click on a worktree whose peer isn't connected
  _peerAway(name) {
    const p = (this.daemon.peers || []).find((x) => x.name === name) || {};
    vscode.window.showInformationMessage(name + ' isn’t connected' + (p.detail ? ': ' + p.detail : '') + '.', 'Connect').then((c) => {
      if (c) this.daemon.request('peer.retry', { name }).catch(() => {});
    });
  }
  // the branch the repo's worktrees go into, when it isn't its default (Settings → Repositories)
  repoBase(slug) {
    try { return (((JSON.parse(fs.readFileSync(path.join(WTD, 'config.json'), 'utf8')).repos || {})[peers.split(slug).slug]) || {}).base || ''; } catch { return ''; }
  }
  _row(slug, name) { return this.daemon && this.daemon.wts.get(slug + '/' + name); }
  // a WSL worktree's folder is its \\wsl.localhost view (the daemon sends it as the row's path)
  _wtPath(slug, name) { const r = this._row(slug, name); return r && r.path ? r.path : path.join(DEV, 'worktrees', slug, name); }
  _key(slug, name) { return slug + '' + name; }
  clearUnread(key) { if (this._unread[key]) { this._unread[key] = false; this._postRoster(); } }
  markUnread(key) { if (!this._unread[key]) { this._unread[key] = true; this._postRoster(); } }
  // The Claude account a worktree session currently runs under: its durable binding (set by
  // `account switch`) if any, else 'default'. Mirrors agent.sh's resolution for display/target-picking.
  // Which account a session is running under. The binding file is authoritative (agent.sh writes it on
  // every launch), but sessions started before that existed have none — infer those from where Claude
  // is actually writing their transcript, rather than assuming 'default' and offering to "switch" a
  // session to the account it's already on.
  _bindingAccount(slug, name) {
    const file = (slug + '-' + name).replace(/[.:]/g, '-').replace(/\//g, '__');
    try {
      const v = fs.readFileSync(path.join(WTD, 'state', 'session-accounts', file), 'utf8').trim();
      if (v) return v;
    } catch {}
    return this._inferAccount(slug, name, file) || 'default';
  }

  // Claude stores a session's transcript under <CLAUDE_CONFIG_DIR>/projects/<mangled cwd>/<id>.jsonl.
  // A worktree that has run under two accounts has a copy in each, so take the freshest — the stale
  // one is from before the switch.
  _inferAccount(slug, name, file) {
    let id = '';
    try { id = fs.readFileSync(path.join(WTD, 'state', 'session-ids', file), 'utf8').trim(); } catch {}
    if (!id) return null;
    const enc = this._wtPath(slug, name).replace(/\//g, '\\').replace(/[^A-Za-z0-9]/g, '-');
    let best = null, bestM = -1;
    for (const a of this._accounts()) {
      try {
        const m = fs.statSync(path.join(a.dir, 'projects', enc, id + '.jsonl')).mtimeMs;
        if (m > bestM) { bestM = m; best = a.name; }
      } catch {}
    }
    return best;
  }

  // max(5h, 7d) utilization % for an account, from the panel's cached usage poll (null = unknown)
  _utilOf(accName) {
    const u = this._lastUsage[accName];
    if (!u) return null;
    return Math.round(Math.max((u.five_hour && u.five_hour.used) || 0, (u.seven_day && u.seven_day.used) || 0));
  }
  // Pick the switch target: the logged-in account with the MOST remaining capacity (lowest max 5h/7d
  // utilization), excluding the current one and any fully-maxed. Uses the usage the panel already
  // polled (this._lastUsage) so we don't re-hit the rate-limited usage endpoint. null if none qualify.
  _pickSwitchTarget(currentName) {
    let best = null, bestUtil = 101;
    for (const a of this._accounts()) {
      if (a.name === currentName) continue;
      let email = '', tok = '';
      try { email = (JSON.parse(fs.readFileSync(a.json, 'utf8')).oauthAccount || {}).emailAddress || ''; } catch {}
      try { tok = (JSON.parse(fs.readFileSync(path.join(a.dir, '.credentials.json'), 'utf8')).claudeAiOauth || {}).accessToken || ''; } catch {}
      if (!email || !tok) continue;                       // not logged in → skip
      const util = this._utilOf(a.name) ?? 0;             // unknown usage → assume fresh
      if (util >= 100) continue;                          // fully maxed → skip
      if (util < bestUtil) { bestUtil = util; best = a.name; }
    }
    return best;
  }
  // Roster ⇄ action: continue this worktree on any other logged-in Claude or Codex account, live or
  // stopped. `account switch` carries the chat over for Claude → Claude (transcript copy; we /compact on
  // the target, since the source is usually exhausted), and otherwise writes a handoff brief that the
  // relaunched agent starts from.
  switchAccount(slug, name) {
    const row = this._row(slug, name), peer = peers.split(slug).peer;   // a peer's session uses the peer's logins
    const cur = peer ? (row && row.account) || 'default' : this._bindingAccount(slug, name);
    wtdRun((peer ? ['peer', 'run', peer, '--'] : []).concat(['account', 'ls', '--json']), { timeout: 15000 }, (e, so) => {
      let list = [];
      try { list = JSON.parse(so); } catch {}
      if (e || !Array.isArray(list)) { vscode.window.showErrorMessage('account switch: could not list accounts' + (e ? ': ' + e.message : '')); return; }
      const label = (a) => a.provider === 'codex' ? 'codex:' + a.name : a.name;
      const best = peer ? null : this._pickSwitchTarget(cur);
      const items = list.filter((a) => a.logged_in && label(a) !== cur).map((a) => {
        const util = a.provider === 'claude' && !peer ? this._utilOf(a.name) : null;
        const sameChat = a.provider === 'claude' && !cur.startsWith('codex:');
        return {
          label: (a.provider === 'codex' ? '$(hubot) ' : '$(sparkle) ') + a.name + (label(a) === best ? '  $(star-full) most headroom' : ''),
          description: [a.provider, a.email].filter(Boolean).join(' · '),
          detail: (util === null ? (a.provider === 'codex' ? 'usage not tracked' : 'usage unknown') : util + '% used')
            + ' — ' + (sameChat ? 'resumes the same conversation' : 'new session, seeded with a handoff brief'),
          target: label(a), util: util === null ? 50 : util, sameChat,
        };
      }).sort((x, y) => (y.target === best) - (x.target === best) || x.util - y.util);
      if (!items.length) {
        vscode.window.showWarningMessage('No other logged-in Claude or Codex account. Add one in Settings → Accounts.');
        return;
      }
      vscode.window.showQuickPick(items, {
        title: 'Continue ' + name + ' on another account (now: ' + cur + ')',
        placeHolder: 'Pick the account to continue on. Reopening restarts the session.',
        matchOnDescription: true,
      }).then((pick) => {
        if (!pick) return;
        wtdRun(['account', 'switch', slug, name, '--to', pick.target], { timeout: 60000 }, (e2, so2, se2) => {
          if (e2) { vscode.window.showErrorMessage('account switch failed: ' + ((se2 || '').trim() || e2.message)); return; }
          let res = {};
          try { res = JSON.parse(so2); } catch {}
          const resume = res.mode === 'resume';
          vscode.window.showInformationMessage(name + ' → ' + pick.target + (resume ? ': resuming the same chat and compacting…' : ': starting a new session from a handoff brief…'));
          this._relaunch(slug, name, resume ? '/compact' : null);
        });
      });
    });
  }
  // End the session (a daemon-hosted one outlives its terminal tab), then reopen it: `agent` reads the
  // new binding and launches under the target account. `after` is typed in once it's back up.
  _relaunch(slug, name, after) {
    const key = this._key(slug, name);
    wtdRun(['agent', 'stop', slug, name], { timeout: 15000 }, () => {
      const t = this._terms.get(key) || vscode.window.terminals.find((x) => termName(x) === peers.tabName(slug, name));
      if (t) { try { t.dispose(); } catch {} this._terms.delete(key); }
      setTimeout(() => {
        this.openOrFocus(slug, name);
        if (after) setTimeout(() => { const nt = this._terms.get(key); if (nt && nt.exitStatus === undefined) nt.sendText(after, true); }, 7000);
      }, 1400);
    });
  }
  // a roster row was opened: focus the existing terminal if we have one (incl. a reload-revived tab
  // matched by name), otherwise launch a new one.
  openOrFocus(slug, name, glyph) {
    if (_termsReady) { _termsReady.then(() => this.openOrFocus(slug, name, glyph)); return; }   // just reloaded: don't miss a revived tab
    const key = this._key(slug, name);
    let branch = '?';
    try {
    _dbg(`OPEN slug=${JSON.stringify(slug)} name=${JSON.stringify(name)} | terms=[${_termDump()}]`);
    let t = this._terms.get(key);
    const inMap = !!t;
    // Only reuse a LIVE terminal. After a window reload the tab may be revived but its agent/claude
    // process already exited (exitStatus set) — reusing it would focus a dead tab that never relaunches.
    if (!t || t.exitStatus !== undefined) {
      t = vscode.window.terminals.find((x) => termName(x) === peers.tabName(slug, name) && x.exitStatus === undefined);
    }
    if (t && t.exitStatus === undefined) { branch = inMap ? 'reuse-map' : 'reuse-byname'; t.show(); }
    else {
      const row = this._row(slug, name);
      if (row && row.unreachable) { this._peerAway(row.peer); return; }
      branch = 'create';
      disposeDeadTerminals(peers.tabName(slug, name));   // reap reload-orphaned dead tabs so they can't be focused instead
      const nm = peers.tabName(slug, name);   // tab = worktree name only (no slug, no status glyph — status shows in the roster)
      t = vscode.window.createTerminal({ name: nm, location: { viewColumn: vscode.ViewColumn.One },
        env: wtdTermEnv(), shellPath: wtdExe(), shellArgs: ['agent', slug, name] });
      t.show();
    }
    this._terms.set(key, t);
    this._shownShell = null;   // a click on the row also brings back a closed bottom panel
    this._focusSession(t, this.onTermActive(t));   // select it + dock its shell and Changes (no event fires if it was already active)
    this.clearUnread(key);
    _dbg(`  -> branch=${branch} tname=${JSON.stringify(t && t.name)} exit=${t && t.exitStatus}`);
    setTimeout(() => this._postRoster(), 1500);
    } catch (e) {
      _dbg(`  -> THREW branch=${branch}: ${e && (e.stack || e.message)}`);
      vscode.window.showErrorMessage('claude-status open failed (' + slug + ' ' + name + '): ' + (e && e.message));
    }
  }
  // Open (or focus) the pinned fleet assistant: one durable Claude session in the dev base that
  // manages worktrees via the wtd PATH commands. Mirrors openOrFocus but with a reserved name and
  // no slug/worktree of its own; `assistant` (the PATH command) handles resume.
  openOrFocusAssistant() {
    let t = this._asstTerm;
    if (!t || t.exitStatus !== undefined) t = vscode.window.terminals.find((x) => termName(x) === ASST_NAME && x.exitStatus === undefined);
    if (t && t.exitStatus === undefined) { t.show(); }
    else {
      disposeDeadTerminals(ASST_NAME);
      t = vscode.window.createTerminal({ name: ASST_NAME, location: { viewColumn: vscode.ViewColumn.One },
        env: wtdTermEnv(), shellPath: wtdExe(), shellArgs: ['assistant'] });
      t.show();
    }
    this._asstTerm = t; this._current = t;
    this._focusSession(t);
    this._unread[ASST_NAME] = false;   // opening/focusing the assistant clears its unread (like a worktree)
    setTimeout(() => this._postRoster(), 800);
  }

  // Open (or focus) the pinned plain terminal: an ordinary login shell in the dev base for quick
  // ad-hoc commands. Like the assistant row, but runs no Claude session — just an interactive shell.
  openOrFocusTerminal() {
    let t = this._term;
    if (!t || t.exitStatus !== undefined) t = vscode.window.terminals.find((x) => termName(x) === TERM_NAME && x.exitStatus === undefined);
    if (t && t.exitStatus === undefined) { t.show(); }
    else {
      disposeDeadTerminals(TERM_NAME);
      t = vscode.window.createTerminal({ name: TERM_NAME, location: { viewColumn: vscode.ViewColumn.One },
        env: wtdTermEnv(), shellPath: bashShell(), shellArgs: ['-l', '-i'] });
      t.show();
    }
    this._term = t; this._current = t;
    this._focusSession(t);
    setTimeout(() => this._postRoster(), 800);
  }
  // A roster click leaves focus in the webview, and docking (editor layout change) can move it too:
  // once both settle, put the keyboard in the session so typing goes straight to the agent.
  _focusSession(t, docked) {
    Promise.resolve(docked).catch(() => {}).then(() => setTimeout(() => {
      if (t.exitStatus !== undefined || this._current !== t) return;
      t.show(false);
      vscode.commands.executeCommand('workbench.action.terminal.focus');
    }, FOCUS_DELAY_MS));
  }

  // Add an image to the focused session without the broken native-Windows clipboard paste: grab the
  // clipboard image (else let the user pick a file), stage it to a space-free path under .wtd/state,
  // and INSERT that absolute path into the terminal (no Enter). Claude Code auto-detects the image
  // path on submit and loads the picture — see the file-path image-input mechanism.
  pasteImage() {
    const target = this._current || vscode.window.activeTerminal;   // the session, not the shell under it
    if (!target) { vscode.window.showInformationMessage('claude-status: open a session first, then add an image.'); return; }
    const pick = () => {
      vscode.window.showOpenDialog({ canSelectMany: true, openLabel: 'Add image',
        filters: { Images: PASTE_IMAGE_EXTS } }).then((uris) => {
        if (!uris || !uris.length) return;
        try { this._insertImages(target, uris.map((u, i) => this._stageImageFile(u.fsPath, i))); }
        catch (e) { vscode.window.showErrorMessage('claude-status: image copy failed: ' + e.message); }
      });
    };
    if (!IS_WIN) return pick();
    // Windows: try the clipboard first (the case native paste can't handle); else pick a file.
    this._stageClipboardImages((files) => (files.length ? this._insertImages(target, files) : pick()));
  }

  // Ctrl+V into a focused session: paste TEXT normally, but if the clipboard holds an IMAGE or copied
  // image FILES (and no text), stage them to space-free paths and INSERT those so Claude Code loads the
  // pictures — the same trick as the 📷 button, minus the file-picker fallback. Bound to ctrl+v when a
  // terminal is focused (Windows only; tmux/native paste handles it elsewhere). We check clipboard text
  // first so the common text paste stays instant and never spawns powershell.
  // `args.editor` (from the keybinding): an editor-area terminal has the focus.
  async smartPaste(args) {
    const target = focusedTerminal(args) || this._current;
    // the paste command acts on the active terminal, so make it the one being typed in
    if (target && target !== vscode.window.activeTerminal) target.show(false);
    const normalPaste = () => vscode.commands.executeCommand('workbench.action.terminal.paste');
    let text = '';
    try { text = await vscode.env.clipboard.readText(); } catch {}
    if (text) return normalPaste();          // any text on the clipboard → ordinary paste
    if (!IS_WIN || !target) return normalPaste();
    this._stageClipboardImages((files) => (files.length ? this._insertImages(target, files) : normalPaste()));
  }

  // insert staged image paths (no Enter); Claude Code / Codex pick up an image path on submit
  _insertImages(target, files) {
    target.show();
    target.sendText(files.map((f) => (IS_WIN ? f.replace(/\//g, '\\') : f)).join(' ') + ' ', false);
  }

  // copy into the space-free staging dir so the inserted path can't trip Claude's path auto-detect
  _stageImageFile(src, i = 0) {
    const dir = path.join(WTD, 'state', 'pasted-images');
    fs.mkdirSync(dir, { recursive: true });
    const staged = path.join(dir, 'img-' + Date.now() + (i ? '-' + i : '') + (path.extname(src) || '.png'));
    fs.copyFileSync(src, staged);
    return staged;
  }

  // Windows clipboard → staged image paths: a bitmap (screenshot) is saved as png; copied files
  // (Explorer Ctrl+C) are staged only if every one is an image. [] when there's nothing to stage.
  _stageClipboardImages(cb) {
    const dir = path.join(WTD, 'state', 'pasted-images');
    try { fs.mkdirSync(dir, { recursive: true }); } catch {}
    const dest = path.join(dir, 'img-' + Date.now() + '.png');
    const psPath = dest.replace(/\//g, '\\').replace(/'/g, "''");
    const ps = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $i=[System.Windows.Forms.Clipboard]::GetImage(); if($i){ $i.Save('" + psPath + "',[System.Drawing.Imaging.ImageFormat]::Png); $i.Dispose(); exit 0 }; $f=[System.Windows.Forms.Clipboard]::GetFileDropList(); if($f.Count){ $f; exit 4 }; exit 3";
    cp.execFile('powershell.exe', ['-NoProfile', '-STA', '-Command', ps], { timeout: 8000 }, (e, out) => {
      if (!e) return cb([dest]);
      if (e.code !== 4) return cb([]);
      const files = String(out).split(/\r?\n/).filter(Boolean);
      if (!files.every((f) => PASTE_IMAGE_EXTS.includes(path.extname(f).slice(1).toLowerCase()))) return cb([]);
      let staged = [];
      try { staged = files.map((f, i) => this._stageImageFile(f, i)); } catch {}
      cb(staged);
    });
  }

  // map a staged mockup (…/state/previews/<slug>/<name…>/<label>.html) back to slug/name/label.
  // name may contain '/', so: first segment = slug, last = label, the middle = name. Needs ≥3 segments
  // (old single-file layout has ≤2 and is ignored).
  _previewKey(fsPath) {
    let rel = path.relative(path.join(WTD, 'state', 'previews'), fsPath).replace(/\\/g, '/');
    if (rel.startsWith('..')) return null;
    rel = rel.replace(/\.html$/i, '');
    const segs = rel.split('/');
    if (segs.length < 3) return null;
    const slug = segs.shift(), label = segs.pop(), name = segs.join('/');
    if (!slug || !name || !label) return null;
    return { slug, name, label };
  }

  // a worktree's previews, read from disk: its own .claude/previews (wherever the worktree lives) + staged mockups
  _scanPreviews(slug, name, listed) {
    const key = this._key(slug, name);
    const out = pvs.scan(this._wtPath(slug, name), path.join(WTD, 'state', 'previews', slug, name), listed);
    if (out.length) this._preview[key] = out; else delete this._preview[key];
    return out;
  }

  // the plan and previews are tabs in the Changes panel's bottom pane
  showPreview(slug, name) {
    if (this.changes) this.changes.showPreview(slug, name).catch((e) => vscode.window.showErrorMessage('Preview: ' + e.message));
  }

  // Start on a step of the Plan tab: hand it to the worktree's Claude session — open the session first if
  // it isn't live yet (then wait for Claude to boot before typing).
  startPlanItem(slug, name, title) {
    const key = this._key(slug, name);
    const prompt = 'Start this plan step: ' + title + ' — when it lands, tick it in .claude/plans/active-plan.md.';
    const send = (term) => { term.show(); term.sendText(prompt, true); this._current = term; };
    let t = this._terms.get(key);
    if (!t || t.exitStatus !== undefined) t = vscode.window.terminals.find((x) => termName(x) === peers.tabName(slug, name) && x.exitStatus === undefined);
    if (t && t.exitStatus === undefined) { this._terms.set(key, t); send(t); }
    else {
      this.openOrFocus(slug, name);                     // launches `agent <slug> <name>`
      const created = this._terms.get(key);
      if (created) setTimeout(() => send(created), 2500);   // give Claude a moment to come up before typing
    }
    setTimeout(() => this._postRoster(), 1500);
  }

  _showPreviewByKey(key) { const i = key.indexOf('\x01'); if (i >= 0) this.showPreview(key.slice(0, i), key.slice(i + 1)); }

  // the worktree key of the currently-focused session (null for assistant/terminal/non-worktree)
  // ---- the linked ticket (github-issue-spec.md) ----
  async ticketMenu(slug, name) {
    const id = slug + '/' + name;
    const info = await wtdJson(['ticket', 'show', id]).catch(() => ({}));
    const link = info && info.link;
    const items = [];
    if (info && info.exists) items.push({ label: '$(go-to-file) Open github-issue-spec.md', act: 'open' });
    items.push({ label: '$(link) ' + (link ? 'Link a different issue or PR…' : 'Link an issue or PR…'),
      description: link ? 'now ' + link.repo + '#' + link.number : 'the PR for the branch is picked up automatically', act: 'link' });
    items.push({ label: '$(refresh) Refresh from GitHub', act: 'sync' });
    if (link) items.push({ label: '$(debug-disconnect) Unlink', act: 'unlink' });
    const row = this._daemonRows().rows.find((r) => r.id === id);
    const decorated = !!(row && this.boards && this.boards.decorate([row]));
    const board = row && this.boards && this.boards.config().boards[slug];
    if (board && board.key) {
      if (decorated && row.item) items.unshift({ label: '$(project) Unlink the project item', description: row.board, act: 'itemOff' });
      items.unshift({ label: '$(project) ' + (row.item ? 'Change the' : 'Link a') + ' project item…', description: board.key, act: 'item' });
    }
    if (row && row.pr) items.unshift({ label: '$(github) Open PR #' + row.pr.number + ' on GitHub', description: row.pr.state.toLowerCase(), act: 'pr' });
    const it = await vscode.window.showQuickPick(items, { title: 'Ticket · ' + id, placeHolder: 'The agent reads github-issue-spec.md instead of querying GitHub' });
    if (!it) return;
    const row0 = this._row(slug, name);
    const file = info && info.path && (row0 && row0.peer ? row0.path && path.join(row0.path, info.path.split(/[\\/]/).pop()) : info.path);   // the peer names it its own way
    const openIt = () => file && wsl.there(file) && vscode.window.showTextDocument(wslfs.fileUri(file), { viewColumn: vscode.ViewColumn.Two, preview: true });
    if (it.act === 'open') return openIt();
    if (it.act === 'pr') return vscode.env.openExternal(vscode.Uri.parse(row.pr.url));
    if (it.act === 'itemOff') { this.boards.setItem(row.path, null); await wtdJson(['ticket', 'unlink', id]).catch(() => {}); return this._postRoster(); }
    if (it.act === 'item') {
      const load = wtdJson(['issues', 'ls', slug]).then((r) => this.boards.pickable((r.items || []).filter((i) => i.item_id), this._daemonRows().rows).map((i) => ({
        label: (i.mine ? '$(account) ' : '') + (i.number ? '#' + i.number + '  ' : '') + i.title, description: i.status || '', item: i })));
      const p = await vscode.window.showQuickPick(load, { title: 'Project item · ' + id, placeHolder: 'Which item on ' + board.key + '?', matchOnDescription: true });
      if (!p) return;
      this.boards.setItem(row.path, p.item.item_id);
      if (p.item.number && p.item.repo) await wtdJson(['ticket', 'link', id, p.item.repo + '#' + p.item.number]).catch((e) => vscode.window.showErrorMessage(e.message));
      return this._postRoster();
    }
    if (it.act === 'link') {
      const spec = await vscode.window.showInputBox({ title: 'Link ' + id + ' to…', prompt: 'An issue or PR URL, owner/repo#123, or #123 for this repo',
        value: link ? link.repo + '#' + link.number : '' });
      if (!spec) return;
      const r = await wtdJson(['ticket', 'link', id, spec.trim()]);
      vscode.window.setStatusBarMessage('$(issues) Linked ' + id + ' to ' + r.repo + '#' + r.number, 5000);
      return openIt();
    }
    if (it.act === 'unlink') { await wtdJson(['ticket', 'unlink', id]); vscode.window.setStatusBarMessage('$(issues) Unlinked ' + id, 4000); return; }
    await vscode.window.withProgress({ location: vscode.ProgressLocation.Window, title: 'Refreshing the ticket for ' + id }, () =>
      new Promise((res) => wtdRun(['ticket', 'sync', id], { timeout: 60000 }, (e, so, se) => {
        if (e) vscode.window.showErrorMessage('Ticket refresh failed: ' + ((se || '').trim() || e.message));
        else vscode.window.setStatusBarMessage('$(issues) ' + (so || '').trim(), 5000);
        res();
      })));
  }

  // ---- layout: Claude chat over the worktree's shell (bottom panel), Changes in the right sidebar ----
  // one shell that follows the selected worktree, rather than one each
  _sharedOn() { return vscode.workspace.getConfiguration('claudeStatus').get('sharedShell', true); }
  _shared() {
    return this._sharedShells || (this._sharedShells = new SharedShells({
      dir: path.join(WTD, 'state', 'shells'),
      terminals: () => vscode.window.terminals,
      create: (name, place) => vscode.window.createTerminal(Object.assign({ name, location: vscode.TerminalLocation.Panel, iconPath: new vscode.ThemeIcon('terminal') }, place.options)),
    }));
  }
  // where a worktree's shared shell runs: this machine or a distro. null: it needs a shell of its own.
  // Its folder is the dev root's, not a worktree's: on Windows that would keep the worktree from being removed.
  _shellPlace(slug, name) {
    const row = this._row(slug, name), other = peers.shell(row, IS_WIN), wt = this._wtPath(slug, name);
    if (other) return other.shellPath === 'wsl.exe' ? { id: 'wsl:' + other.shellArgs[1], cd: row.peer_path, wsl: true, options: { shellPath: 'wsl.exe', shellArgs: ['-d', other.shellArgs[1], '--cd', '~'] } } : null;
    if ((row && (row.unreachable || row.peer)) || !fs.existsSync(wt)) return null;
    const own = fs.existsSync(path.join(WTD, 'custom', 'repos', slug, 'tools')) ? slug : '';   // this repo's tools are on its PATH
    return { id: 'local:' + own, cd: wt.replace(/\\/g, IS_WIN ? '/' : '\\'), options: { cwd: DEV, env: wtdTermEnv(slug), shellPath: bashShell(), shellArgs: ['-l', '-i'] } };
  }
  // shells left from when every worktree had one
  _offerCloseShells() {
    if (this._offered) return;
    this._offered = true;
    const old = vscode.window.terminals.filter((t) => /^sh · /.test(termName(t)) && t.exitStatus === undefined);
    if (old.length) vscode.window.showInformationMessage('Worktrees now share one terminal. ' + old.length + ' separate one' + (old.length === 1 ? ' is' : 's are') + ' still open.', 'Close ' + (old.length === 1 ? 'it' : 'them'))
      .then((c) => { if (c) for (const t of old) { try { t.dispose(); } catch {} } });
  }
  _shellOn() { return vscode.workspace.getConfiguration('claudeStatus').get('sessionShell', true); }
  // drop an empty editor column left by an earlier layout
  async ensureLayout() {
    const groups = vscode.window.tabGroups.all, empty = groups.filter((g) => !g.tabs.length);
    if (groups.length > 1 && empty.length) { try { await vscode.window.tabGroups.close(empty, true); } catch {} }
  }
  _shellName(slug, name) { return 'sh · ' + slug + '/' + name; }
  _shellKey(t) {
    if (!t) return null;
    for (const [k, v] of this._shells) if (v === t) return k;
    const own = this._shared().entry(t); if (own) return own.key;
    const m = /^sh · ([^/]+)\/(.+)$/.exec(termName(t));   // a reload-revived shell
    if (m) { const k = this._key(m[1], m[2]); if (!this._shells.has(k) && t.exitStatus === undefined) this._shells.set(k, t); return k; }
    return null;
  }
  // where a session shell's commands are recorded for `wtd term` (null: not one of ours, or turned off)
  _shellLog(t) {
    const k = this._shellKey(t);
    if (!k || !vscode.workspace.getConfiguration('claudeStatus').get('shellLog', true)) return null;
    const i = k.indexOf('\x01'), wt = this._wtPath(k.slice(0, i), k.slice(i + 1));
    return fs.existsSync(wt) ? path.join(wt, '.claude', 'term.log') : null;
  }
  // a session started another worktree in the background: its row is live; offer to open it
  onStarted({ id, by }) {
    const i = id.indexOf('/');
    vscode.window.showInformationMessage((by === '_dev' ? 'An agent' : by) + ' started ' + id + ' in the background.', 'Open')
      .then((c) => { if (c === 'Open') this.openOrFocus(id.slice(0, i), id.slice(i + 1)); });
  }
  // show (creating on first use) the worktree's plain shell in the bottom panel
  async _showShell(slug, name, session) {
    if (!this._shellOn()) return;
    const key = this._key(slug, name);
    const place = this._sharedOn() && this._shellPlace(slug, name);
    if (place) {
      if (this._shownShell === key) return;
      this._offerCloseShells();
      const t = this._shared().forWorktree(key, place);
      this._shownShell = key;
      t.show(true);
      if (session && session.exitStatus === undefined) session.show(true);
      return;
    }
    let sh = this._shells.get(key);
    if (sh && sh.exitStatus !== undefined) { this._shells.delete(key); sh = null; }
    if (sh && this._shownShell === key) return;   // already the one showing
    if (!sh) {
      sh = vscode.window.terminals.find((x) => termName(x) === this._shellName(slug, name) && x.exitStatus === undefined);
      if (!sh) {
        // a WSL worktree's shell is a login shell inside its distro, never a Windows one
        // (and a peer's runs on the peer's side)
        const row = this._row(slug, name), inWsl = peers.shell(row, IS_WIN);
        const wt = this._wtPath(slug, name);
        if ((row && row.unreachable) || (!inWsl && !fs.existsSync(wt))) return;
        sh = vscode.window.createTerminal(Object.assign({ name: this._shellName(slug, name), location: vscode.TerminalLocation.Panel,
          iconPath: new vscode.ThemeIcon('terminal') },
          inWsl || { cwd: wt, env: row && row.peer ? undefined : wtdTermEnv(slug), shellPath: bashShell(), shellArgs: ['-l', '-i'] }));
      }
      this._shells.set(key, sh);
    }
    this._shownShell = key;
    if (!await this._toPanel(sh)) sh.show(true);
    // showing a terminal makes it the active one; hand that back to the session (focus never moved)
    if (session && session.exitStatus === undefined) session.show(true);
  }
  // VS Code brings a shell back where it was: one from an older layout is a tab in the editor area. Move it,
  // keeping what runs in it. The command acts on the active editor terminal, so make sure that's the shell.
  async _toPanel(sh) {
    const tab = () => vscode.window.tabGroups.all.flatMap((g) => g.tabs).find((t) => t.input instanceof vscode.TabInputTerminal && t.label === sh.name);
    if (!tab()) return false;
    sh.show(false);
    for (let i = 0; i < 20; i++) {
      await new Promise((res) => setTimeout(res, 100));
      const t = tab();
      if (t && t.isActive && t.group.isActive) { await vscode.commands.executeCommand('workbench.action.terminal.moveToTerminalPanel'); return true; }
    }
    return false;
  }
  // Close everything that holds a worktree's folder open — its session + shell terminals, editors and
  // diffs on its files, the Changes panel's watch — before it's archived or deleted. On Windows any of
  // them makes `git worktree move/remove` fail. Called by our Archive/Delete and on the daemon's
  // `release` push (when the archive/rm came from a CLI or the assistant).
  async releaseWorktree(w) {
    let slug = w.slug, name = w.name;
    if ((!slug || !name) && w.id) { const i = w.id.indexOf('/'); slug = w.id.slice(0, i); name = w.id.slice(i + 1); }
    if (!slug || !name) return;
    const key = this._key(slug, name), wt = this._wtPath(slug, name);
    const kill = new Set();
    const t = this._terms.get(key); if (t) kill.add(t);
    const sh = this._shells.get(key); if (sh) kill.add(sh);
    for (const x of vscode.window.terminals) { const e = this._shared().entry(x); if (e && e.key === key) kill.add(x); }
    const others = new Set([...this._terms.entries()].filter(([k]) => k !== key).map(([, v]) => v));
    const under = (p) => { if (!p) return false; const a = path.resolve(p).toLowerCase(), b = path.resolve(wt).toLowerCase(); return a === b || a.startsWith(b + path.sep); };
    for (const x of vscode.window.terminals) {
      const n = termName(x);
      if (n === this._shellName(slug, name) || (!t && n === peers.tabName(slug, name) && !others.has(x))) kill.add(x);
      // any other shell sitting in the folder (e.g. a duplicate revived after a reload) holds it too
      const cwd = (x.shellIntegration && x.shellIntegration.cwd) || (x.creationOptions && x.creationOptions.cwd);
      if (cwd && under(typeof cwd === 'string' ? cwd : cwd.fsPath)) kill.add(x);
    }
    for (const x of kill) { try { x.dispose(); } catch {} }
    this._terms.delete(key); this._shells.delete(key);
    if (this._shownShell === key) this._shownShell = null;
    if (this.changes) this.changes.forget(slug, name);
    if (this.gitView && this.gitView.target && this.gitView.target.slug === slug && this.gitView.target.name === name) {
      this.gitView.target = null; this.gitView.state = null; this.gitView.refresh();
    }
    const holds = (u) => !!u && ((u.scheme === 'file' && under(u.fsPath))
      || (u.scheme === 'wtd-git' && (() => { try { return under(JSON.parse(u.query).wt); } catch { return false; } })()));
    const tabs = [];
    for (const g of vscode.window.tabGroups.all) for (const tab of g.tabs) {
      const i = tab.input || {};
      if (holds(i.uri) || holds(i.original) || holds(i.modified)) tabs.push(tab);
    }
    if (tabs.length) { try { await vscode.window.tabGroups.close(tabs, true); } catch {} }
    if (kill.size || tabs.length) await new Promise((r) => setTimeout(r, 600));   // let the processes exit
    this._postRoster();
  }

  _focusedWorktreeKey() { return this._terminalKey(this._current || vscode.window.activeTerminal); }
  // the worktree key a session terminal belongs to (null for the assistant / dev shell / other terminals)
  _terminalKey(t) {
    if (!t || termName(t) === ASST_NAME || termName(t) === TERM_NAME) return null;
    for (const [k, v] of this._terms) if (v === t) return k;
    const n = termName(t);   // a reload-revived tab we didn't create this run: match by name
    if (this.daemon) for (const w of this.daemon.wts.values()) if (w.slug && peers.tabName(w.slug, w.name) === n && w.id !== '_dev') return this._key(w.slug, w.name);
    for (const k of Object.keys(this._preview)) if (peers.tabName(...k.split('\x01')) === n) return k;
    return null;
  }

  // ⋯ → Open plan / previews: the focused worktree's, in the Changes panel
  previewFocused() {
    const key = this._focusedWorktreeKey();
    if (key) this._showPreviewByKey(key);
    else vscode.window.showInformationMessage('Focus a worktree session first.');
  }

  onTermClosed(t) { const sk = this._shellKey(t); this._shared().closed(t); if (sk) { if (this._shells.get(sk) === t) this._shells.delete(sk); if (this._shownShell === sk) this._shownShell = null; return; }
    if (this._current === t) { this._current = null; this._postRoster(); } if (this._asstTerm === t) this._asstTerm = null; if (this._term === t) this._term = null; for (const [k, v] of this._terms) if (v === t) { this._terms.delete(k); break; } }
  // → resolves once its shell + Changes panel are docked
  onTermActive(t) {
    if (!t) return;
    if (this._shellKey(t)) return;   // the bottom shell: the session above stays the selected one
    this._current = t; setTimeout(() => this._postRoster(), 0);   // mark the focused session as selected
    const tk = this._terminalKey(t);   // …and the Changes tree
    let docked;
    if (tk) { const j = tk.indexOf('\x01'); const s = tk.slice(0, j), n = tk.slice(j + 1);
      if (this.gitView) this.gitView.follow(s, n);
      if (!this._terms.has(tk) && t.exitStatus === undefined) this._terms.set(tk, t);   // adopt a reload-revived session
      const mine = this._terms.get(tk) === t;
      // one after the other: both move the focus around
      docked = Promise.resolve(this.changes && this.changes.follow(s, n)).catch(() => {}).then(() => mine && this._current === t && this._showShell(s, n, t)).catch(() => {}); }
    for (const [k, v] of this._terms) if (v === t) { this.clearUnread(k); return docked; }
    // also match a reload-revived terminal by name
    for (const k of Object.keys(this._unread)) { if (this._unread[k] && termName(t) === peers.tabName(...k.split('\x01'))) { this.clearUnread(k); return docked; } }
    return docked;
  }

  // "New session": the toolbar button and the `WorkTreeDev: New Session` palette command. With wtd.exe
  // installed it's the guided picker; without it, the original free-text prompt.
  newAgent() {
    return newSessionWizard(this).catch((e) => vscode.window.showErrorMessage('New session: ' + e.message));
  }


  // Agent messages awaiting the user's approval. Nothing reaches the target agent without an Approve
  // click. A toast can be missed (Do Not Disturb, auto-hide), so the status-bar item, the Fleet view
  // badge, the 💬 badge on the sender's row and the Changes panel's Approvals tab stay until every
  // request is decided.
  _pendingMsgs() { return ((this.daemon && this.daemon.messages) || []).filter((m) => m.state === 'pending'); }

  _onMessages() {
    this._notifiedMsgs = this._notifiedMsgs || new Set();
    const pending = this._pendingMsgs();
    this._msgCue(pending);
    if (this.changes) this.changes.onMessages();
    const fresh = pending.filter((m) => !this._notifiedMsgs.has(m.id));
    fresh.forEach((m) => this._notifiedMsgs.add(m.id));
    if (fresh.length > 1) {   // e.g. on connect: one toast, not a stack of them
      vscode.window.showInformationMessage('$(comment-discussion) ' + fresh.length + ' agent messages are awaiting your approval', 'Review')
        .then((ch) => { if (ch === 'Review') this.showApprovals(); });
      return;
    }
    for (const m of fresh) {
      const first = (m.body.split('\n').find((l) => l.trim()) || '').slice(0, 160);
      vscode.window.showInformationMessage('$(comment-discussion) ' + m.from + ' wants to message ' + m.to + ': “' + first + (m.body.length > first.length ? '…' : '') + '”', 'Approve', 'Edit', 'Deny', 'Open')
        .then((ch) => {
          if (ch === 'Approve') this._decide(m.id, true);
          else if (ch === 'Edit') this._editMessage(m);
          else if (ch === 'Deny') this._decide(m.id, false);
          else if (ch === 'Open') this.showApprovals(m.from);
        });
    }
  }

  _msgCue(pending = this._pendingMsgs()) {
    const n = pending.length;
    const tip = n + ' agent message' + (n === 1 ? '' : 's') + ' awaiting your approval — click to review';
    if (this.msgBar) {
      this.msgBar.text = '$(comment-discussion) ' + n + ' awaiting approval';
      this.msgBar.tooltip = tip;
      if (n) this.msgBar.show(); else this.msgBar.hide();
    }
    if (this.view) this.view.badge = n ? { value: n, tooltip: tip } : undefined;
  }

  // The Approvals tab for `id`'s messages (sent or received); without one, the focused worktree's, or
  // every worktree's. The quick pick when the Changes panel is turned off.
  async showApprovals(id) {
    const pending = this._pendingMsgs();
    if (!this.changes || !this.changes.enabled()) return this.reviewMessages(id);
    const involves = (wid) => pending.some((m) => m.from === wid || m.to === wid);
    const fk = this._focusedWorktreeKey(), focused = fk && fk.replace('\x01', '/');
    let all = false;
    if (!id) { id = focused && involves(focused) ? focused : null; all = !id; }
    if (!id) { const m = pending.find((x) => this.daemon.wts.has(x.from)) || pending.find((x) => this.daemon.wts.has(x.to)); id = m ? (this.daemon.wts.has(m.from) ? m.from : m.to) : focused; }
    const w = id && this.daemon.wts.get(id);
    if (!w || !w.slug) return this.reviewMessages();
    return this.changes.showApprovals(w.slug, w.name, all);
  }

  _decide(id, approve, body) {
    const m = ((this.daemon && this.daemon.messages) || []).find((x) => x.id === id);
    const target = m && this.daemon.wts.get(m.to);
    const when = !target ? 'delivered when the target’s session runs' : target.status === 'working' || target.status === 'reviewing' ? 'delivered when ' + m.to + ' finishes its turn' : 'delivering to ' + m.to + ' now';
    return this.daemon.request('message.decide', Object.assign({ id, approve }, body ? { body } : {}))
      .then(() => vscode.window.setStatusBarMessage(approve ? '$(check) Message #' + id + ' approved — ' + when : '$(x) Message #' + id + ' denied', 6000),
            (e) => vscode.window.showErrorMessage('Message #' + id + ': ' + e.message));
  }

  _decideMany(ids, approve) {
    return this.daemon.request('message.decide', { ids, approve })
      .catch(() => Promise.all(ids.map((id) => this.daemon.request('message.decide', { id, approve }).catch(() => {}))))   // a daemon without bulk decide
      .then(() => vscode.window.setStatusBarMessage((approve ? '$(check) Approved ' : '$(x) Denied ') + ids.length + ' message' + (ids.length === 1 ? '' : 's'), 6000),
            (e) => vscode.window.showErrorMessage('Messages: ' + e.message));
  }

  async reviewMessage(id) {
    const m = this._pendingMsgs().find((x) => x.id === id);
    if (!m) return;
    const gone = !this.daemon.wts.has(m.to);
    const ch = await vscode.window.showInformationMessage('Message #' + m.id + ' from ' + m.from + ' to ' + m.to, { modal: true,
      detail: m.body + '\n\n— ' + (gone ? m.to + ' no longer exists; this can never be delivered.' : 'Delivered to ' + m.to + '’s agent as a prompt when its current turn ends (right away if it’s idle).') }, 'Approve', 'Edit', 'Deny');
    if (ch === 'Approve') return this._decide(id, true);
    if (ch === 'Deny') return this._decide(id, false);
    if (ch === 'Edit') return this._editMessage(m);
  }

  async _editMessage(m) {
    const doc = await vscode.workspace.openTextDocument({ content: m.body, language: 'markdown' });
    await vscode.window.showTextDocument(doc, { preview: false });
    const go = await vscode.window.showInformationMessage('Edit message #' + m.id + ' to ' + m.to + ' in the editor, then send it.', 'Send edited', 'Deny');
    if (go === 'Send edited') { await this._decide(m.id, true, doc.getText()); }
    else if (go === 'Deny') { await this._decide(m.id, false); }
    if (vscode.window.activeTextEditor && vscode.window.activeTextEditor.document === doc)
      await vscode.commands.executeCommand('workbench.action.revertAndCloseActiveEditor');
  }

  // every pending request in one list: pick some (stale ones, e.g. to a removed worktree), then
  // approve or deny them together, or step through each
  async reviewMessages(from) {
    const pending = this._pendingMsgs().filter((m) => !from || m.from === from);
    if (!pending.length) { vscode.window.setStatusBarMessage('$(check) No messages awaiting approval', 4000); return; }
    if (pending.length === 1) return this.reviewMessage(pending[0].id);
    const items = pending.map((m) => {
      const gone = !this.daemon.wts.has(m.to);
      return { m, picked: true, label: '#' + m.id + ' ' + m.from + ' → ' + m.to, description: (gone ? '$(warning) target gone · ' : '') + fmtAge(m.created),
               detail: (m.body.split('\n').find((l) => l.trim()) || '').slice(0, 200) };
    });
    const sel = await vscode.window.showQuickPick(items, { canPickMany: true, title: 'Agent messages awaiting approval', placeHolder: 'Select messages, then choose what to do with them' });
    if (!sel || !sel.length) return;
    const ids = sel.map((it) => it.m.id), s = ids.length === 1 ? '' : 's';
    const act = await vscode.window.showQuickPick([
      { label: '$(eye) Review each', description: 'Approve / Edit / Deny one at a time', a: 'each' },
      { label: '$(check) Approve ' + ids.length + ' message' + s, a: 'approve' },
      { label: '$(x) Deny ' + ids.length + ' message' + s, a: 'deny' },
    ], { title: ids.length + ' message' + s + ' selected' });
    if (!act) return;
    if (act.a === 'each') { for (const id of ids) await this.reviewMessage(id); return; }
    return this._decideMany(ids, act.a === 'approve');
  }

  // user-defined roster groups (stored by the daemon). Names come from native input boxes.
  async _groupOp(m) {
    const d = this.daemon;
    if (!d || !d.running) { vscode.window.showWarningMessage('Start the daemon to edit groups.'); return; }
    const groups = d.groups || [];
    const nameOf = (id) => (groups.find((g) => g.id === id) || {}).name || '';
    const ask = (value, title) => vscode.window.showInputBox({ title, value, prompt: 'Group name', validateInput: (v) => (v.trim() && v.trim().length <= 60) ? null : '1–60 characters' });
    switch (m.cmd) {
      case 'groupNew': {
        const name = await ask('', 'New group'); if (!name) return;
        await d.request('group.create', { name: name.trim() });
        return;
      }
      case 'groupRename': {
        const name = await ask(nameOf(m.id), 'Rename group'); if (!name) return;
        return d.request('group.update', { id: m.id, name: name.trim() });
      }
      case 'groupDelete': {
        const ch = await vscode.window.showWarningMessage('Delete the group "' + nameOf(m.id) + '"?', { modal: true, detail: 'Its worktrees move to Ungrouped. Nothing else changes.' }, 'Delete group');
        if (ch === 'Delete group') return d.request('group.delete', { id: m.id });
        return;
      }
      case 'groupCollapse': return d.request('group.update', { id: m.id, collapsed: !!m.collapsed });
      case 'groupAssign': return d.request('group.assign', { worktree: m.worktree, group: m.group || null });
      case 'groupReorder': return d.request('group.reorder', { ids: m.ids || [] });
    }
  }

  // the toolbar's ⋯ menu: occasional actions, kept out of the main row
  moreMenu() {
    let testsExcluded = false; try { testsExcluded = fs.existsSync(TESTS_FLAG); } catch {}
    let muted = false;
    try { const tb = vscode.workspace.getConfiguration('accessibility.signals').get('terminalBell') || {}; muted = (tb.sound || 'auto') === 'off'; } catch {}
    const items = [
      { label: '$(settings-gear) Settings', description: 'repos, accounts, GitHub, daemon', run: () => this._openSettings && this._openSettings() },
      { label: '$(terminal) Open terminal', description: 'a shell in the dev base', run: () => this.openOrFocusTerminal() },
      { label: '$(hubot) Open assistant', description: 'fleet-management session', run: () => this.openOrFocusAssistant() },
      { label: '$(device-camera) Add image to focused session', description: 'clipboard screenshot or a file', run: () => this.pasteImage() },
      { label: '$(file-media) Open plan / previews', description: 'of the focused worktree', run: () => this.previewFocused() },
      { label: '$(book) Docs', description: 'open or create a local document', run: () => docsOpen() },
      { label: '$(calendar) Daily log', description: 'what got done, day by day', run: () => daylogOpen() },
      { label: '$(beaker) Test files in diffs: ' + (testsExcluded ? 'excluded' : 'included'), description: 'click to ' + (testsExcluded ? 'include' : 'exclude'),
        run: () => this._onMsg && this._onMsg({ cmd: 'toggleTests' }) },
      { label: (muted ? '$(bell-slash)' : '$(bell)') + ' Turn-end sound: ' + (muted ? 'off' : 'on'), description: 'click to ' + (muted ? 'enable' : 'mute'), run: () => this.toggleBell() },
    ];
    if (this._daemonMode() && this.daemon.running)
      items.push({ label: '$(refresh) Refresh fleet now', description: 'rescan worktrees + re-check git', run: () => this.daemon.request('refresh', {}).catch(() => {}) });
    vscode.window.showQuickPick(items, { placeHolder: 'WorkTreeDev' }).then((it) => { if (it) it.run(); });
  }

  resolveWebviewView(view) {
    this.view = view;
    this._msgCue();
    const media = vscode.Uri.joinPath(this._extUri, 'media');
    view.webview.options = { enableScripts: true, localResourceRoots: [media] };
    view.webview.html = this._html().replace('__CODICON_HREF__', view.webview.asWebviewUri(vscode.Uri.joinPath(media, 'codicon.css')).toString());

    this._onMsg = (m) => {
      if (!m) return;
      if (m.cmd === 'ready') {
        // The webview's script just finished loading. Messages posted before that (the initial posts
        // fire the instant html is set, and a window reload re-parses the webview from scratch) are
        // silently dropped — so the script announces itself and we replay the full state.
        if (this._postAll) this._postAll();
      } else if (m.cmd === 'jsError') {
        _dbg('webview script error: ' + m.msg);
      } else if (m.cmd === 'restartToUpdate') {
        this.restartToUpdate();
      } else if (m.cmd === 'reloadWindow') {
        vscode.commands.executeCommand('workbench.action.reloadWindow');
      } else if (m.cmd === 'open' && m.slug && m.name) {
        this.openOrFocus(m.slug, m.name, m.glyph);   // focus an existing tab instead of duplicating
      } else if (m.cmd === 'markunread' && m.slug && m.name) {
        this.markUnread(this._key(m.slug, m.name));   // flag the row yellow to revisit (clears on open/focus)
      } else if (m.cmd === 'hold' && m.slug && m.name) {
        wtdRun(['agent', 'hold', m.slug, m.name], { timeout: 15000 }, (e, so, se) => {
          if (e) vscode.window.showErrorMessage('Could not put it on hold: ' + ((se || '').trim() || e.message));
          this._postRoster();
        });
      } else if (m.cmd === 'column' && m.slug && m.name && typeof m.column === 'string') {
        try { this.boards.setColumn(this._wtPath(m.slug, m.name), m.column); } catch (e) { vscode.window.showErrorMessage(e.message); }
        this._postRoster();
      } else if (m.cmd === 'archive' && m.slug && m.name) {
        vscode.window.showWarningMessage(
          'Archive ' + m.slug + ' ' + m.name + '?  Ends its session and moves it to worktrees/' + m.slug + '/archive/ (reopen later from the roster).',
          { modal: true }, 'Archive'
        ).then((ch) => {
          if (ch !== 'Archive') return;
          this.releaseWorktree(m).then(() => wtdRun(['archive', m.slug, m.name], { timeout: 60000 }, (e, so, se) => {
            if (e) vscode.window.showErrorMessage('archive failed: ' + ((se || '').trim() || e.message));
            else vscode.window.showInformationMessage('Archived ' + m.slug + ' ' + m.name);
            this._postRoster();
          }));
        });
      } else if (m.cmd === 'archiveAll' && Array.isArray(m.items) && m.items.length) {
        vscode.window.showWarningMessage('Archive all ' + m.items.length + ' in ' + m.column + '?', { modal: true,
          detail: m.items.map((w) => w.slug + ' ' + w.name).join('\n') + '\n\nEnds their sessions. Reopen any of them later.' }, 'Archive all').then(async (ch) => {
          if (ch !== 'Archive all') return;
          const failed = [];
          for (const w of m.items) {
            await this.releaseWorktree(w);
            await new Promise((res) => wtdRun(['archive', w.slug, w.name], { timeout: 60000 }, (e, so, se) => { if (e) failed.push(w.name + ': ' + ((se || '').trim() || e.message)); res(); }));
          }
          if (failed.length) vscode.window.showErrorMessage('Not archived: ' + failed.join('; '));
          this._postRoster();
        });
      } else if (m.cmd === 'delete' && m.slug && m.name) {
        // Two-option modal: remove the worktree (keep the branch) or also force-delete the branch.
        // We never pass --force up front (it would silently discard uncommitted/untracked work). A
        // clean delete is tried first; only if `agent rm` reports a dirty worktree do we ask, in a
        // SECOND modal, whether to force-delete and discard — so destroying work is always an explicit
        // extra confirmation, never agent-inferred.
        vscode.window.showWarningMessage(
          'Delete ' + m.slug + ' ' + m.name + '?  Ends its session and removes the worktree. "+ branch" also force-deletes the git branch — any unpushed commits on it are lost.',
          { modal: true }, 'Delete worktree', 'Delete worktree + branch'
        ).then((ch) => {
          if (ch !== 'Delete worktree' && ch !== 'Delete worktree + branch') return;
          const withBranch = ch === 'Delete worktree + branch';
          const run = (force) => {
            const args = ['agent', 'rm', m.slug, m.name, '-y'];
            if (force) args.push('--force');
            if (withBranch) args.push('--branch');
            wtdRun(args, { timeout: 60000 }, (e, so, se) => {
              const out = ((se || '') + (so || '')).trim();
              if (!e) {
                vscode.window.showInformationMessage('Deleted ' + m.slug + ' ' + m.name + (withBranch ? ' (+ branch)' : ''));
                setTimeout(() => this._postRoster(), 600);
                return;
              }
              if (!force && /--force|modified or untracked/i.test(out)) {   // dirty worktree → ask before discarding
                vscode.window.showWarningMessage(
                  m.slug + ' ' + m.name + ' has uncommitted or untracked changes. Force-delete and DISCARD them?',
                  { modal: true }, 'Force delete'
                ).then((c) => { if (c === 'Force delete') run(true); });
                return;
              }
              vscode.window.showErrorMessage('delete failed: ' + (out || e.message));
            });
          };
          this.releaseWorktree(m).then(() => run(false));
        });
      } else if (m.cmd === 'switchAccount' && m.slug && m.name) {
        this.switchAccount(m.slug, m.name);
      } else if (m.cmd === 'terminate' && m.slug && m.name) {
        vscode.window.showWarningMessage(
          'End the session for ' + m.slug + ' ' + m.name + '?  The worktree (branch, changes, reviews) stays — only the live Claude session ends. Reopen it from the roster.',
          { modal: true }, 'End session'
        ).then((ch) => {
          if (ch !== 'End session') return;
          wtdRun(['agent', 'stop', m.slug, m.name], { timeout: 15000 }, (e, so, se) => {
            if (e) vscode.window.showErrorMessage('end session failed: ' + ((se || '').trim() || e.message));
            setTimeout(() => this._postRoster(), 800);
          });
        });
      } else if (m.cmd === 'dismissLost' && m.slug && m.name) {
        wtdRun(['agent', 'stop', m.slug, m.name], { timeout: 15000 }, (e, so, se) => {
          if (e) vscode.window.showErrorMessage('dismiss failed: ' + ((se || '').trim() || e.message));
          setTimeout(() => this._postRoster(), 300);
        });
      } else if (m.cmd === 'newAgent') {
        this.newAgent();
      } else if (m.cmd === 'daemonToggle') {
        this.toggleDaemon();
      } else if (m.cmd === 'more') {
        this.moreMenu();
      } else if (m.cmd && m.cmd.startsWith('group')) {
        this._groupOp(m).catch((e) => vscode.window.showErrorMessage('Group: ' + e.message));
      } else if (m.cmd === 'reviewMessages' && m.worktree) {
        this.showApprovals(m.worktree);
      } else if (m.cmd === 'resources') {
        if (this.resources) this.resources.open();
      } else if (m.cmd === 'settings') {
        if (this._openSettings) this._openSettings();
      } else if (m.cmd === 'newAssistant') {
        this.openOrFocusAssistant();
      } else if (m.cmd === 'newTerminal') {
        this.openOrFocusTerminal();
      } else if (m.cmd === 'preview' && m.slug) {
        this.showPreview(m.slug, m.name);
      } else if (m.cmd === 'previewFocused') {
        this.previewFocused();
      } else if (m.cmd === 'ticket' && m.slug) {
        this.ticketMenu(m.slug, m.name).catch((e) => vscode.window.showErrorMessage('Ticket: ' + e.message));
      } else if (m.cmd === 'pasteImage') {
        this.pasteImage();
      } else if (m.cmd === 'toggleTests') {
        // flip the global "exclude test files from diffs" flag, then re-seed live diffs so it shows now
        try {
          if (fs.existsSync(TESTS_FLAG)) fs.unlinkSync(TESTS_FLAG);
          else { fs.mkdirSync(path.dirname(TESTS_FLAG), { recursive: true }); fs.writeFileSync(TESTS_FLAG, ''); }
        } catch (e) { vscode.window.showErrorMessage('toggle tests failed: ' + e.message); }
        this._postTests();
        if (this.gitView) this.gitView.testsToggled();
        if (this.changes) this.changes.testsToggled();
      } else if (m.cmd === 'toggleBell') {
        this.toggleBell();
      }
    };
    view.webview.onDidReceiveMessage((m) => this._onMsg(m));

    // Each post is independently fire-walled: a throw in one (a failing fetch, a bad file, a patched
    // https that throws synchronously) must not take down the others or the refresh timers — an
    // unguarded throw here aborts resolveWebviewView and leaves the panel permanently on its static
    // HTML ("waiting for a session…"). Failures land in .wtd/state/open-debug.log.
    const safe = (tag, fn) => {
      try {
        const r = fn();
        if (r && typeof r.catch === 'function') r.catch((e) => _dbg('panel ' + tag + ' FAILED: ' + ((e && e.stack) || e)));
      } catch (e) { _dbg('panel ' + tag + ' FAILED: ' + ((e && e.stack) || e)); }
    };
    const postAll = () => { safe('daemon', () => this._postDaemon()); safe('limits', () => this._postLimits());
      safe('roster', () => this._postRoster());
      safe('monitor', () => this._postMonitor()); safe('tests', () => this._postTests()); safe('bell', () => this._postBell());
      safe('update', () => this._postUpdate()); };
    this._postAll = postAll;   // re-run on the webview's 'ready' handshake (initial posts can beat the script)
    postAll();
    // usage is polled by the daemon; re-post every 60s so the 'stale' age marker advances.
    this.limTimer = setInterval(() => safe('limits', () => this._postLimits()), 60000);
    // everything is push-driven by the daemon; this slow tick only catches terminal-focus drift
    this.rosTimer = setInterval(() => safe('roster', () => this._postRoster()), 30000);
    view.onDidChangeVisibility(() => { if (view.visible) postAll(); this._syncMetrics(); });
    this._syncMetrics();
    view.onDidDispose(() => {
      if (this.limTimer) clearInterval(this.limTimer);
      if (this.rosTimer) clearInterval(this.rosTimer);
      if (this.monTimer) clearInterval(this.monTimer);
      this.limTimer = this.rosTimer = this.monTimer = this.view = this._postAll = null;
      this._syncMetrics();
    });
  }

  // tell the webview whether test files are currently excluded from the diffs (flag-file presence)
  _postTests() {
    if (!this.view || !this.view.visible) return;
    let excluded = false; try { excluded = fs.existsSync(TESTS_FLAG); } catch {}
    this.view.webview.postMessage({ type: 'teststate', excluded });
  }

  // whether the turn-end bell SOUND is muted (accessibility.signals.terminalBell.sound === "off")
  _postBell() {
    if (!this.view || !this.view.visible) return;
    let muted = false;
    try { const tb = vscode.workspace.getConfiguration('accessibility.signals').get('terminalBell') || {}; muted = (tb.sound || 'auto') === 'off'; } catch {}
    this.view.webview.postMessage({ type: 'bell', muted });
  }

  // header 🔔 button: mute/unmute the turn-end sound alert (writes the workspace setting live)
  toggleBell() {
    const cfg = vscode.workspace.getConfiguration('accessibility.signals');
    const tb = cfg.get('terminalBell') || {};
    const muted = (tb.sound || 'auto') === 'off';
    cfg.update('terminalBell', { ...tb, sound: muted ? 'auto' : 'off' }, vscode.ConfigurationTarget.Workspace)
      .then(() => this._postBell(), (e) => vscode.window.showErrorMessage('claude-status: toggle bell failed: ' + (e && e.message)));
  }

  // how many Codex logins exist: ~/.codex (once signed in) + each ~/.codex-accounts/<name>
  _codexAccounts() {
    let n = fs.existsSync(path.join(HOME, '.codex', 'auth.json')) ? 1 : 0;
    try { n += fs.readdirSync(path.join(HOME, '.codex-accounts'), { withFileTypes: true }).filter((d) => d.isDirectory()).length; } catch {}
    return n;
  }
  // every configured account: the default (~/.claude) + each ~/.claude-accounts/<name>
  _accounts() {
    const list = [{ name: 'default', dir: path.join(HOME, '.claude'), json: path.join(HOME, '.claude.json') }];
    try {
      for (const d of fs.readdirSync(path.join(HOME, '.claude-accounts'), { withFileTypes: true }))
        if (d.isDirectory()) { const dir = path.join(HOME, '.claude-accounts', d.name); list.push({ name: d.name, dir, json: path.join(dir, '.claude.json') }); }
    } catch {}
    return list;
  }

  // gather usage for ALL accounts and post them together so the panel shows each (no overwrite)
  _postLimits() {
    if (!this.view || !this.view.visible) return;
    // the daemon polls usage; while it's stopped the last pushed numbers stay (marked stale by age)
    const list = (this.daemon && this.daemon.accounts) || [];
    for (const a of list) this._lastUsage[a.name] = a;   // for the ⇄ account-switch target pick
    this._askPeerLimits();
    const there = [...this._peerLimits].map(([peer, accounts]) => ({ peer, accounts, text: this._peerBadge(peer) }));
    this.view.webview.postMessage({ type: 'limits', accounts: peers.mergeAccounts(list, IS_WIN ? 'Windows' : 'here', there), places: there.length > 0 });
    if (list.length) this._maybeNotifyLimit(list);
  }

  _peerBadge(peer) {
    const w = [...this.daemon.wts.values()].find((x) => x.peer === peer);
    const p = (this.daemon.peers || []).find((x) => x.name === peer) || {};
    return (peers.badge(w || { peer, platform: p.platform }) || { text: peer }).text;
  }
  // a peer's sessions run on its own logins: ask it for their limits, once a minute while the panel shows
  _askPeerLimits() {
    this._peerLimits = this._peerLimits || new Map();
    const up = ((this.daemon && this.daemon.running && this.daemon.peers) || []).filter((p) => p.state === 'connected').map((p) => p.name);
    for (const p of [...this._peerLimits.keys()]) if (!up.includes(p)) this._peerLimits.delete(p);
    this._peerAsked = this._peerAsked || new Map();
    for (const p of up) {
      const sent = this.daemon.peers.find((x) => x.name === p).accounts;   // pushed since beta.29
      if (sent) { this._peerLimits.set(p, sent); continue; }
      if (Date.now() - (this._peerAsked.get(p) || 0) < 50000) continue;
      this._peerAsked.set(p, Date.now());
      wtdJson(['peer', 'accounts', p]).then((l) => { if (Array.isArray(l)) { this._peerLimits.set(p, l); this._postLimits(); } }, () => {});
    }
  }

  // When a logged-in account crosses ~95% of a limit, nudge the user ONCE per reset window (deduped by
  // account + reset time) to switch a session off it — the assist half of the one-click switch feature.
  _maybeNotifyLimit(list) {
    this._notified = this._notified || {};
    try {
      for (const a of list) {
        if (!a || a.nologin || a.provider === 'codex') continue;   // switching moves Claude sessions only
        const util = Math.max((a.five_hour && a.five_hour.used) || 0, (a.seven_day && a.seven_day.used) || 0);
        if (util < 95) continue;
        const rk = (a.five_hour && a.five_hour.resets_at) || (a.seven_day && a.seven_day.resets_at) || '';
        const key = a.name + '@' + rk;
        if (this._notified[key]) continue;
        this._notified[key] = true;
        const tgt = this._pickSwitchTarget(a.name);
        vscode.window.showWarningMessage(
          'Claude account "' + a.name + '" is at ' + Math.round(util) + '% of its limit. ' +
          (tgt ? 'Click ⇄ on a session to continue it on another account ("' + tgt + '" has the most headroom).'
               : 'Click ⇄ on a session to continue it on another Claude or Codex account.')
        );
      }
    } catch {}
  }



  async _postRoster(opts) {
    if (!this.view || !this.view.visible) return;
    // coalesce: a refresh requested while one is running runs once more after it (never in parallel)
    if (this._rosBusy) { this._rosAgain = { git: !!(opts && opts.git) || !!(this._rosAgain && this._rosAgain.git) }; return; }
    this._rosBusy = true;
    try { await this._postRosterNow(opts); }
    finally {
      this._rosBusy = false;
      const again = this._rosAgain; this._rosAgain = null;
      if (again) this._postRoster(again);
    }
  }

  // daemon mode: rows straight from the pushed fleet state (no git, no registry reads; only a stat of each github-issue-spec.md)
  _daemonRows() {
    const rows = []; const live = new Set();
    const pendingFrom = {};
    for (const m of this.daemon.messages || []) if (m.state === 'pending') for (const k of new Set([m.from, m.to])) pendingFrom[k] = (pendingFrom[k] || 0) + 1;
    for (const w of this.daemon.wts.values()) {
      if (w.kind === 'dev') continue;   // the assistant has its own pinned row
      const slug = w.slug, name = w.name;
      rows.push({ id: w.id, path: w.path || this._wtPath(slug, name), peer: w.peer || '', unreachable: !!w.unreachable, badge: peers.badge(w), group: w.group || null, parent: w.parent || null, slug, name, status: w.status === 'none' ? '' : w.status, dirty: !!(w.git && w.git.dirty), ahead: (w.git && w.git.ahead) || 0,
                  branch: (w.git && w.git.branch) || '', plan: w.plan_title || '', account: w.account || '', live: !!w.live, kind: w.kind || '', program: w.program || '', platform: w.platform || 'windows', msgPending: pendingFrom[w.id] || 0, limitResetsAt: w.limit_resets_at || 0, resumeAt: w.resume_at || 0, lostAt: (!w.live && w.lost_at) || 0, resumedAt: (w.live && w.resumed_at) || 0, quietFor: quietFor(w), ticket: w.peer ? null : ticketOf(w.path) });
      if (w.status === 'hold' && !w.peer) { try { rows[rows.length - 1].since = Math.floor(fs.statSync(path.join(w.path, '.claude-status')).mtimeMs / 1000); } catch {} }
      if (w.live) live.add(slug + '-' + name);
    }
    return { rows, live };
  }

  async _postRosterNow(opts) {
    const { rows, live } = this._daemonRows();
    // resolve which row is the currently-focused session: by exact terminal if we opened it, else
    // (e.g. after a window reload, when _terms is empty) fall back to matching the terminal's name.
    // sync the focused terminal from VSCode (covers editor-area terminals — assistant/terminal/sessions —
    // whose focus the cached _current can miss); keep the cache when focus is on a non-terminal.
    if (vscode.window.activeTerminal) this._current = vscode.window.activeTerminal;
    const cur = this._current; let curKey = null;
    if (cur) for (const [k, v] of this._terms) if (v === cur) { curKey = k; break; }
    const sections = this.boards ? this.boards.decorate(rows) : null;
    // mark a row "unread" when it flips to 'input' (agent finished → your turn); cleared on open/focus
    for (const w of rows) {
      const key = this._key(w.slug, w.name);
      const prev = this._lastStatus[key];
      // flipped to 'input' (your turn) — but only "unread" if you weren't focused on it when it did
      // (if it's the current session you saw the prompt live; don't nag when you switch away).
      if (w.status === 'input' && prev !== undefined && prev !== 'input' && key !== curKey) this._unread[key] = true;
      this._lastStatus[key] = w.status;
      w.unread = !!this._unread[key];
      // a peer's files can be slow to read: its previews are looked up when it's opened
      w.preview = w.peer ? !!this._preview[key] : this._scanPreviews(w.slug, w.name).length > 0;   // 🖼 on the row
      w.active = live.has(w.slug + '-' + w.name);   // has a live tmux session (vs. closed/inactive)
      w.current = !!cur && (curKey ? key === curKey : termName(cur) === peers.tabName(w.slug, w.name));   // focused session
    }
    // pinned assistant row state: live if a terminal named "assistant" exists; selected if it's focused.
    // Unread works exactly like a worktree row: the assistant's status sentinel (in the dev base) flips
    // to 'input' (your turn) while you're not focused on it → highlight yellow; cleared when you focus it.
    const asstTerm = vscode.window.terminals.find((x) => termName(x) === ASST_NAME);
    const asstCurrent = !!cur && termName(cur) === ASST_NAME;
    const dv0 = this.daemon.wts.get('_dev'); const asstStatus = dv0 && dv0.status !== 'none' ? dv0.status : '';
    const aprev = this._lastStatus[ASST_NAME];
    if (asstStatus === 'input' && aprev !== undefined && aprev !== 'input' && !asstCurrent) this._unread[ASST_NAME] = true;
    this._lastStatus[ASST_NAME] = asstStatus;
    if (asstCurrent) this._unread[ASST_NAME] = false;   // focused → clear (mirrors clearUnread on worktrees)
    const assistant = { active: !!asstTerm, current: asstCurrent, unread: !!this._unread[ASST_NAME] };
    // pinned plain-terminal row state (same idea, for the "terminal" row above the assistant)
    const plainTerm = vscode.window.terminals.find((x) => termName(x) === TERM_NAME);
    const terminal = { active: !!plainTerm, current: !!cur && termName(cur) === TERM_NAME };
    let multiAccount = false; try { multiAccount = this._accounts().length + this._codexAccounts() > 1; } catch {}
    // groups: null = legacy grouping by repo (no daemon installed); edits need the daemon running
    const groups = this.daemon.groups || [];
    const canEditGroups = this.daemon.running;
    if (this.view && this.view.visible) this.view.webview.postMessage({ type: 'roster', rows, assistant, terminal, multiAccount, groups, canEditGroups, sections });
    if (this.boards && this.view && this.view.visible) this.boards.refresh(rows);   // re-posts when GitHub's side changed
  }

  // daemon mode = wtd.exe is installed (whether or not the daemon is running right now)
  _daemonMode() { return !!this.daemon; }

  _postDaemon() {
    if (!this.view || !this.view.visible) return;
    this.view.webview.postMessage({ type: 'daemon', installed: daemonInstalled(), running: !!(this.daemon && this.daemon.running), busy: !!this._daemonBusy });
  }

  // --- auto-update (installed builds): the panel banner, a toast when it needs the user, Reload window ---
  _updateView() {
    const u = this.daemon && this.daemon.update;
    if (!u || u.mode !== 'installed') return null;
    const a = u.last_apply;
    // the daemon already runs the new build, but this window still has the old extension loaded
    if (a && a.ok && a.vsix_changed && a.to === u.version && this._extVersion && this._extVersion !== a.to) return { kind: 'reload', version: a.to };
    if (u.phase === 'applying') return { kind: 'applying', version: u.staged || u.latest };
    if (u.staged) return { kind: 'ready', version: u.staged, hosted: u.hosted_sessions || 0, policy: u.settings && u.settings.restartWithLiveSessions };
    if (u.phase === 'downloading') { const p = u.progress; return { kind: 'downloading', version: u.latest, pct: p && p.total ? Math.floor(p.done * 100 / p.total) : null }; }
    return null;
  }

  _postUpdate() {
    if (!this.view || !this.view.visible) return;
    this.view.webview.postMessage({ type: 'update', u: this._updateView() });
  }

  _onUpdate() {
    const v = this._updateView();
    const u = this.daemon && this.daemon.update;
    const a = u && u.last_apply;
    // a build that failed its health check was rolled back: say so once (per machine)
    if (a && !a.ok && (u.failed || []).includes(a.to) && this._state && this._state.get('wtd.rolledBack') !== a.to + '@' + a.at) {
      this._state.update('wtd.rolledBack', a.to + '@' + a.at);
      vscode.window.showWarningMessage('WorkTreeDev ' + a.to + ' didn’t start and was rolled back to ' + a.from + '. It won’t be retried.');
    }
    if (!v) return;
    this._toasted = this._toasted || new Set();
    const key = v.kind + ':' + v.version;
    if (this._toasted.has(key)) return;
    if (v.kind === 'reload') {
      this._toasted.add(key);
      vscode.window.showInformationMessage('WorkTreeDev updated to ' + v.version + ' — reload the window to load the new extension.', 'Reload window')
        .then((c) => { if (c) vscode.commands.executeCommand('workbench.action.reloadWindow'); });
    } else if (v.kind === 'ready' && v.hosted > 0 && v.policy !== 'auto') {
      this._toasted.add(key);
      vscode.window.showInformationMessage('WorkTreeDev ' + v.version + ' is ready. ' + (v.policy === 'never'
        ? 'It installs once no agent session is running in the daemon.' : 'Restarting to update interrupts the agent sessions running in the daemon; they reopen by themselves.'), 'Restart to update')
        .then((c) => { if (c) this.restartToUpdate(); });
    }
  }

  restartToUpdate() {
    const u = this.daemon && this.daemon.update;
    const hosted = (u && u.hosted_sessions) || 0;
    const go = () => this.daemon.request('update.apply', { force: true }).catch((e) => vscode.window.showErrorMessage('Couldn’t start the update: ' + e.message));
    if (!hosted) return go();
    vscode.window.showWarningMessage('Restart to update?', { modal: true,
      detail: hosted + ' agent session' + (hosted === 1 ? ' is' : 's are') + ' running in the daemon and will restart. Any turn in progress is interrupted; sessions reopen by themselves and keep their conversations.' }, 'Restart and update')
      .then((c) => { if (c) go(); });
  }

  // Every daemon (the connected installs', then this one) and this window. Their sessions are resumed.
  async restartAll() {
    if (!daemonInstalled() || this._restartingAll) return;
    const all = this.daemon.running ? (await wtdJson(['peer', 'ls', '--json']).catch(() => [])).filter((p) => p.state === 'connected') : [];
    const names = all.map((p) => p.name), apart = all.filter((p) => !peers.follows(p)).map((p) => p.name);   // the rest restart with ours
    const n = [...this.daemon.wts.values()].filter((w) => w.hosted).length;
    const where = names.length ? 'the daemons here and on ' + names.join(', ') : 'the daemon here';
    const go = await vscode.window.showWarningMessage('Restart ' + where + ', and reload this window?', { modal: true,
      detail: n ? n + ' agent session' + (n === 1 ? '' : 's') + ' will restart. Any turn in progress is interrupted; sessions reopen by themselves and keep their conversations.' : 'No agent sessions are running in them.' }, 'Restart and reload');
    if (!go) return;
    this._restartingAll = true;
    const failed = [];
    const step = (what, args) => new Promise((res) => cp.execFile(wtdExe(), args, { timeout: 120000, windowsHide: true }, (e, so, se) => {
      if (e) failed.push(what + ': ' + ((se || '').trim().split('\n').pop() || e.message));
      res();
    }));
    await vscode.window.withProgress({ location: vscode.ProgressLocation.Notification, title: 'Restarting ' + where + '…' }, async () => {
      await Promise.all(apart.map((p) => step(p, ['peer', 'restart', p])));
      await step('here', ['daemon', 'restart']);
    });
    this._restartingAll = false;
    if (failed.length && !(await vscode.window.showErrorMessage('Not everything restarted. ' + failed.join(' · '), 'Reload anyway'))) return;
    vscode.commands.executeCommand('workbench.action.reloadWindow');
  }

  // Start/Stop toggle (panel button, palette commands). The daemon never auto-starts.
  toggleDaemon(want) {
    const running = !!(this.daemon && this.daemon.running);
    const start = want === undefined ? !running : want;
    if (!daemonInstalled()) { vscode.window.showWarningMessage('wtd.exe is not installed — run the WorkTreeDev installer, or install.sh from a checkout (needs Rust).'); return; }
    if (start === running) return;
    // stopping ends the agent sessions the daemon hosts: say so, and only then force it
    const hosted = start ? 0 : [...this.daemon.wts.values()].filter((w) => w.hosted).length;
    if (hosted && !this._confirmedStop) {
      vscode.window.showWarningMessage('Stop the WorkTreeDev daemon?', { modal: true,
        detail: hosted + ' agent session' + (hosted === 1 ? ' is' : 's are') + ' running in it' + ((this.daemon.peers || []).some(peers.follows) ? ' and in WSL, which stops with it,' : '') + ' and will end. Their conversations can be resumed by reopening the worktrees.' }, 'Stop and end sessions')
        .then((ch) => { if (ch) { this._confirmedStop = true; this.toggleDaemon(false); this._confirmedStop = false; } });
      return;
    }
    this._daemonBusy = true; this._postDaemon();
    cp.execFile(wtdExe(), start ? ['daemon', 'start'] : ['daemon', 'stop', '--force'], { timeout: start ? 90000 : 300000,   // it waits for a WSL that doesn't answer
      windowsHide: true }, (e, so, se) => {
      this._daemonBusy = false;
      if (e) vscode.window.showErrorMessage('wtd daemon ' + (start ? 'start' : 'stop') + ' failed: ' + ((se || '').trim() || e.message));
      this._postDaemon();
    });
  }



  // sample resources only while the sidebar or the Resources tab is on screen
  _syncMetrics() {
    const shown = !!((this.view && this.view.visible) || (this.resources && this.resources.visible()));
    if (this.daemon) this.daemon.watchMetrics(shown);
    clearInterval(this._costTimer); this._costTimer = null;
    if (!shown || !this.costs) return;
    this._postCosts();
    this.costs.refresh();
    this._costTimer = setInterval(() => this.costs.refresh(), 60000);   // asks only once its numbers are old
  }
  _postCosts() {
    if (!this.costs) return;
    if (this.resources) this.resources.update();
    if (this.view && this.view.visible) this.view.webview.postMessage({ type: 'costs', rows: (this.costs.rows || []).filter((r) => !r.removed) });
  }

  _postMonitor() {
    if (this.resources) this.resources.update();
    if (!this.view || !this.view.visible) return;
    const m = this.daemon && this.daemon.running ? this.daemon.metrics : null;
    // per worktree: its sessions summed (an agent and a review can run side by side)
    const ps = {};
    for (const s of (m && m.per_session) || []) {
      const r = ps[s.worktree] || (ps[s.worktree] = { cpu: 0, mem: 0, priv: 0, procs: 0, rd: 0, wr: 0, top: [], vm: null });
      r.cpu += s.cpu_pct; r.mem += s.mem_mb; r.priv += s.private_mb; r.procs += s.procs; r.rd += s.read_bps; r.wr += s.write_bps;
      r.top = r.top.concat(s.top || []).sort((a, b) => b.cpu_pct - a.cpu_pct).slice(0, 4);
      if (s.vm) r.vm = s.vm;
    }
    this.view.webview.postMessage({ type: 'monitor', m: m && {
      sess: m.sessions, nag: m.agents, rev: m.reviews, acpu: m.cpu_pct, amem: m.mem_mb,
      mt: m.sys_total_mb, msys: m.sys_used_mb, ncpu: m.ncpu, load: 'n/a',
      scpu: m.sys_cpu_pct || 0, rated: (m.interval_ms || 0) > 0, ps, other: (m.others || [])[0] || null } });
  }





  _html() {
    return `<!DOCTYPE html><html><head><meta charset="utf-8">
<link rel="stylesheet" href="__CODICON_HREF__">
<style>
  html{height:100%;}
  body{padding:4px 8px 6px;margin:0;font:12px var(--vscode-font-family);color:var(--vscode-foreground);display:flex;flex-direction:column;min-height:100vh;box-sizing:border-box;}
  .codicon{font-size:14px;line-height:1;}
  .none{color:var(--vscode-descriptionForeground);font-size:12px;padding:3px 2px;}
  hr{border:none;border-top:1px solid var(--vscode-panel-border,rgba(127,127,127,.2));margin:6px 0;}
  .sect{font-size:11px;font-weight:600;letter-spacing:.4px;text-transform:uppercase;color:var(--vscode-descriptionForeground);margin:8px 2px 2px;display:flex;align-items:center;gap:6px;}
  .sect .n{font-weight:400;opacity:.8;}

  /* --- account usage --- */
  .acctblk{margin-bottom:6px;}
  .acct{color:var(--vscode-descriptionForeground);margin:0 0 2px 2px;display:flex;align-items:center;gap:5px;white-space:nowrap;}
  .acct .who{overflow:hidden;text-overflow:ellipsis;}
  .acct.mine{color:var(--vscode-foreground);font-weight:600;}
  .acct .badge{font-weight:400;}
  .bar{display:flex;align-items:center;gap:6px;height:15px;padding:0 2px;}
  .lbl{width:18px;color:var(--vscode-descriptionForeground);}
  .track{flex:1;height:4px;border-radius:2px;background:var(--vscode-input-background,rgba(127,127,127,.18));overflow:hidden;}
  .fill{display:block;height:100%;width:0;border-radius:2px;transition:width .3s ease;}
  .pct{width:30px;text-align:right;font-variant-numeric:tabular-nums;}
  .meta{min-width:36px;color:var(--vscode-descriptionForeground);font-variant-numeric:tabular-nums;}
  .stale{opacity:.45;} .staleNote{font-size:11px;color:var(--vscode-editorWarning-foreground,#d2a000);margin:1px 2px;}

  /* --- toolbar: native view-toolbar look (no tiles; hover/pressed backgrounds only) --- */
  .toolbar{display:flex;align-items:center;gap:2px;height:26px;margin:2px 0 4px;position:relative;}
  .tb{display:inline-flex;align-items:center;gap:4px;height:22px;min-width:22px;padding:0 4px;box-sizing:border-box;border:1px solid transparent;border-radius:4px;
      background:none;color:var(--vscode-icon-foreground,var(--vscode-foreground));font:inherit;cursor:pointer;white-space:nowrap;}
  .tb:hover{background:var(--vscode-toolbar-hoverBackground,rgba(90,93,94,.31));}
  .tb:focus-visible{outline:1px solid var(--vscode-focusBorder);outline-offset:-1px;}
  .tb.on{background:var(--vscode-inputOption-activeBackground,rgba(0,127,212,.4));border-color:var(--vscode-inputOption-activeBorder,transparent);color:var(--vscode-inputOption-activeForeground,inherit);}
  .tb .t{font-size:12px;}
  .tb.primary{background:var(--vscode-button-background);color:var(--vscode-button-foreground);padding:0 7px 0 5px;}
  .tb.primary:hover{background:var(--vscode-button-hoverBackground);}
  .spacer{flex:1;}
  /* daemon pill: state at rest, the action on hover */
  .pill{gap:5px;padding:0 7px 0 5px;}
  .pill .dot{font-size:10px;}
  .pill.run .dot{color:var(--vscode-testing-iconPassed,#3fb950);}
  .pill.off .dot{color:var(--vscode-descriptionForeground);}
  .pill .act{display:none;} .pill:hover .rest{display:none;} .pill:hover .act{display:inline-flex;align-items:center;gap:5px;}
  .pill.busy{opacity:.6;pointer-events:none;}

  /* search + filter popover */
  #searchRow{display:none;margin:0 0 4px;}
  #searchRow.open{display:block;}
  #q{width:100%;box-sizing:border-box;height:24px;padding:2px 6px;font:inherit;color:var(--vscode-input-foreground);background:var(--vscode-input-background);
     border:1px solid var(--vscode-input-border,transparent);border-radius:2px;outline:none;}
  #q:focus{border-color:var(--vscode-focusBorder);}
  #q::placeholder{color:var(--vscode-input-placeholderForeground);}
  .menu{position:absolute;top:26px;z-index:10;min-width:170px;padding:4px 0;background:var(--vscode-menu-background,var(--vscode-editorWidget-background));
        color:var(--vscode-menu-foreground,inherit);border:1px solid var(--vscode-menu-border,var(--vscode-widget-border,transparent));border-radius:5px;
        box-shadow:0 2px 8px var(--vscode-widget-shadow,rgba(0,0,0,.36));display:none;}
  .menu.open{display:block;}
  .mi{display:flex;align-items:center;gap:8px;height:24px;padding:0 10px;cursor:pointer;}
  .mi:hover{background:var(--vscode-menu-selectionBackground,var(--vscode-list-hoverBackground));color:var(--vscode-menu-selectionForeground,inherit);}
  .mi .chk{width:14px;visibility:hidden;} .mi.sel .chk{visibility:visible;}
  .msep{height:1px;margin:4px 0;background:var(--vscode-menu-separatorBackground,var(--vscode-panel-border));}

  /* --- rows --- */
  .daemonOff{display:flex;align-items:center;gap:8px;margin:2px 0 6px;padding:6px 8px;border-radius:4px;
             background:var(--vscode-inputValidation-warningBackground,rgba(210,160,0,.12));border:1px solid var(--vscode-inputValidation-warningBorder,transparent);}
  .daemonOff .msg{flex:1;color:var(--vscode-foreground);}
  .updBanner{display:flex;align-items:center;gap:8px;margin:2px 0 6px;padding:6px 8px;border-radius:4px;
             background:var(--vscode-inputValidation-infoBackground,rgba(0,122,204,.12));border:1px solid var(--vscode-inputValidation-infoBorder,transparent);}
  .updBanner .msg{flex:1;color:var(--vscode-foreground);}
  #roster.dim .row.wt{opacity:.55;}
  .row{position:relative;display:flex;align-items:center;gap:6px;height:22px;padding:0 4px 0 6px;border-radius:3px;cursor:pointer;font-size:13px;}
  .row:hover{background:var(--vscode-list-hoverBackground);}
  .row .st{flex:none;width:16px;text-align:center;}
  .row .nm{flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}
  .row .sub{color:var(--vscode-descriptionForeground);font-size:12px;margin-left:4px;}
  .row .git{flex:none;color:var(--vscode-descriptionForeground);font-size:12px;font-variant-numeric:tabular-nums;display:flex;gap:4px;}
  .ahead{color:var(--vscode-charts-blue,#4aa3ff);} .dirty{color:var(--vscode-charts-yellow,#d2a000);}
  .plat{flex:none;display:inline-flex;align-items:center;} .plat svg{width:12px;height:12px;display:block;}
  .badge.lost{background:var(--vscode-inputValidation-warningBackground,#6b5300);color:var(--vscode-foreground);}
  .badge{flex:none;font-size:10px;padding:0 5px;border-radius:8px;line-height:15px;background:var(--vscode-badge-background);color:var(--vscode-badge-foreground);}
  .rb{flex:none;font-size:11px;color:var(--vscode-descriptionForeground);opacity:.85;}
  /* user-defined groups */
  .ghdr{position:relative;display:flex;align-items:center;gap:4px;height:22px;margin-top:6px;padding:0 4px 0 2px;border-radius:3px;cursor:pointer;
        font-size:11px;font-weight:600;letter-spacing:.3px;text-transform:uppercase;color:var(--vscode-descriptionForeground);user-select:none;}
  .bcol{margin:2px 0 4px 8px;border-left:2px solid;padding-left:4px;} .bcol.drop{outline:1px dashed var(--vscode-focusBorder);}
  .bhead{display:flex;align-items:center;gap:5px;height:20px;cursor:pointer;font-size:11px;color:var(--vscode-descriptionForeground);} .bhead .bn{opacity:.7;} .bhead .bun{color:var(--vscode-charts-yellow,#d2a000);}
  .bdot{width:7px;height:7px;border-radius:50%;}
  .barch{margin-left:auto;font-size:12px!important;opacity:0;} .bhead:hover .barch{opacity:.8;}
  .ghdr:hover{background:var(--vscode-list-hoverBackground);}
  .ghdr .gn{flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}
  .ghdr .n{font-weight:400;padding:0 6px;border-radius:8px;background:var(--vscode-badge-background);color:var(--vscode-badge-foreground);font-size:10px;line-height:15px;letter-spacing:0;}
  .ghdr .gacts{display:none;align-items:center;} .ghdr:hover .gacts{display:flex;}
  .ghdr .gacts .codicon{padding:3px;border-radius:3px;color:var(--vscode-icon-foreground);} .ghdr .gacts .codicon:hover{background:var(--vscode-toolbar-hoverBackground);}
  .ghdr .gacts .danger:hover{color:var(--vscode-errorForeground);}
  .ghdr.drop,.gbody.drop{outline:1px dashed var(--vscode-focusBorder);outline-offset:-1px;background:var(--vscode-list-dropBackground,rgba(0,127,212,.12));}
  .gbody{min-height:4px;border-radius:3px;}
  .gempty{font-size:12px;color:var(--vscode-descriptionForeground);padding:2px 0 4px 24px;font-style:italic;}
  .row.dragging{opacity:.4;}
  .row.wt.child{padding-left:20px;}
  .msgp{flex:none;display:inline-flex;align-items:center;gap:2px;color:var(--vscode-editorWarning-foreground,#d2a000);padding:0 3px;border-radius:3px;cursor:pointer;font-size:11px;font-variant-numeric:tabular-nums;}
  .msgp:hover{background:var(--vscode-toolbar-hoverBackground);}
  .wt .pv{flex:none;cursor:pointer;padding:2px;border-radius:3px;opacity:.9;}
  .wt .pv:hover{background:var(--vscode-toolbar-hoverBackground);opacity:1;}
  .row.wt:not(.live) .st{opacity:.55;} .row.wt:not(.live) .nm{color:var(--vscode-descriptionForeground);}
  .row.unread{box-shadow:inset 2px 0 0 var(--vscode-charts-yellow,#d2a000);background:rgba(255,216,61,.08);}
  .row.unread .nm{font-weight:600;color:var(--vscode-foreground);}
  .row.current{background:var(--vscode-list-activeSelectionBackground);color:var(--vscode-list-activeSelectionForeground,inherit);}
  .row.current .nm{color:inherit;}
  /* hover actions overlay the right edge so names keep the full width at rest */
  .row .acts{position:absolute;right:2px;top:0;height:22px;display:flex;align-items:center;gap:0;opacity:0;pointer-events:none;padding-left:16px;
             background:linear-gradient(to right,transparent,var(--vscode-sideBar-background,#181818) 35%);}
  .row:hover .acts{opacity:1;pointer-events:auto;}
  .row .acts .codicon{padding:3px;border-radius:3px;color:var(--vscode-icon-foreground);}
  .row .acts .codicon:hover{background:var(--vscode-toolbar-hoverBackground);}
  .row .acts .msgp .codicon{color:inherit;padding:0;background:none;}
  .row .acts .danger:hover{color:var(--vscode-errorForeground);}
  .pins{margin-bottom:2px;}
  .row.pin .st{opacity:.9;} .row.pin:not(.live) .st,.row.pin:not(.live) .nm{opacity:.6;}

  /* --- monitor --- */
  #monwrap{margin-top:auto;}
  .statline{display:flex;flex-wrap:wrap;gap:3px 14px;margin:2px 2px 5px;}
  .stat{display:flex;gap:5px;align-items:baseline;} .sk{color:var(--vscode-descriptionForeground);} .sv{font-variant-numeric:tabular-nums;}
  .mlbl{width:26px;flex:none;color:var(--vscode-descriptionForeground);}
  #mon .bar{height:16px;margin:1px 0;} #mon .meta{min-width:0;text-align:right;white-space:nowrap;}
  #mon{cursor:pointer;border-radius:4px;} #mon:hover{background:var(--vscode-list-hoverBackground);}
  .topline{margin:2px 2px 1px;color:var(--vscode-descriptionForeground);font-size:11px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}
  .row .res{flex:none;font-size:10.5px;color:var(--vscode-descriptionForeground);font-variant-numeric:tabular-nums;white-space:nowrap;}
  .row .cost{flex:none;font-size:10.5px;color:var(--vscode-descriptionForeground);font-variant-numeric:tabular-nums;white-space:nowrap;}
  .row .res.hot{color:var(--vscode-editorWarning-foreground,#d2a000);}
</style></head><body>
<div id="lim"><div class="none">waiting for usage…</div></div>
<hr>
<div class="toolbar" id="toolbar">
  <button class="tb pill off" id="daemon" title="WorkTreeDev daemon"></button>
  <button class="tb" id="active" title="Show only worktrees with a live session"><i class="codicon codicon-zap"></i><span class="t" id="activeTxt">Active</span></button>
  <button class="tb" id="filter" title="Filter by status"><i class="codicon codicon-filter" id="filterIco"></i></button>
  <button class="tb" id="search" title="Search worktrees (name, branch, plan, account)"><i class="codicon codicon-search"></i></button>
  <button class="tb" id="newGroup" title="New group"><i class="codicon codicon-new-folder"></i></button>
  <span class="spacer"></span>
  <button class="tb" id="settings" title="Settings — repos, accounts, GitHub, daemon"><i class="codicon codicon-settings-gear"></i></button>
  <button class="tb" id="more" title="More actions"><i class="codicon codicon-ellipsis"></i></button>
  <button class="tb primary" id="add" title="New session (also: Command Palette → WorkTreeDev: New Session)"><i class="codicon codicon-add"></i><span class="t">New</span></button>
  <div class="menu" id="filterMenu"></div>
</div>
<div id="searchRow"><input id="q" type="text" placeholder="Search worktrees" spellcheck="false"></div>
<div id="daemonOff"></div>
<div id="updBanner"></div>
<div class="pins" id="pins"></div>
<div id="roster"></div>
<div id="monwrap">
<hr>
<div class="sect">Monitor</div>
<div id="mon" title="Click for the Resources view: per-session CPU, memory, processes and disk"><div class="none">…</div></div>
</div>
<script>
  const vsc = acquireVsCodeApi();
  window.addEventListener('error', e => { try{ vsc.postMessage({cmd:'jsError', msg: String(e.message||e)+' @'+(e.lineno||'?')}); }catch(_){} });
  let accts=[], places=false, ros=[], mon=null, asstState={}, termState={}, multiAcct=false, daemon={installed:false,running:false,busy:false};
  let groupsData=null, canEditGroups=false;   // null = legacy repo grouping
  const saved = vsc.getState() || {};
  let activeOnly = !!saved.activeOnly, query = saved.query || '', searchOpen = !!saved.searchOpen, statuses = new Set(saved.statuses || []);
  let ungroupedCollapsed = !!saved.ungroupedCollapsed;
  let sections = null, folded = saved.folded || {};   // board sections; folded: the ones you collapsed
  function save(){ vsc.setState({activeOnly, query, searchOpen, statuses:[...statuses], ungroupedCollapsed, folded}); }

  const GLYPH={working:'🔵',input:'🟡',limited:'⚠️',reviewing:'🟣',pr:'🔹',ir:'🟨',done:'🟢',merged:'🟪',hold:'🛑',stopped:'🔴'};   // editor tab name prefix (host side)
  const STATUS=[
    ['input','Your turn','bell-dot','var(--vscode-charts-yellow,#d2a000)'],
    ['limited','Usage limit','warning','var(--vscode-charts-orange,#e8912d)'],
    ['working','Working','loading codicon-modifier-spin','var(--vscode-charts-blue,#4aa3ff)'],
    ['reviewing','Reviewing','eye','var(--vscode-charts-purple,#c586f0)'],
    ['pr','PR ready','git-pull-request','var(--vscode-charts-blue,#5cc8ff)'],
    ['ir','In review','pass','var(--vscode-charts-yellow,#e8c547)'],
    ['done','Done','pass-filled','var(--vscode-charts-green,#3fb950)'],
    ['merged','Merged','git-merge','var(--vscode-charts-purple,#a371f7)'],
    ['hold','On hold','debug-pause','var(--vscode-descriptionForeground)'],
    ['stopped','Stopped','circle-large-outline','var(--vscode-descriptionForeground)'],
  ];
  const SMAP=Object.fromEntries(STATUS.map(s=>[s[0],s]));
  // the PR poll can see a merge before the daemon does (or with done-on-merge off)
  function asMerged(w){ if(w.merged && ['pr','ir','done'].includes(w.status)) w.status='merged'; return w; }
  const PRIO={input:0,limited:0,reviewing:1,working:2,pr:3,ir:3.5,done:4,merged:4,stopped:5,'':6,hold:7};
  function esc(s){ return String(s==null?'':s).replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c])); }
  function col(p){ return p>=90?'var(--vscode-charts-red,#e5534b)':p>=70?'var(--vscode-charts-yellow,#d2a000)':'var(--vscode-charts-green,#3fb950)'; }
  function rel(ts){ if(!ts) return ''; const s=ts-Math.floor(Date.now()/1000); if(s<=0) return 'resetting'; const h=Math.floor(s/3600),m=Math.floor((s%3600)/60); return h>0?(h+'h'+m+'m'):(m+'m'); }
  function limTxt(ts,resume){ if(resume) return 'limit · resumes '+(resume>Date.now()/1000?limTxt(resume).replace(/^limit · resets /,''):'soon');
    if(!ts) return 'limit'; const s=ts-Math.floor(Date.now()/1000); if(s<=0) return 'limit · reset passed';
    const d=new Date(ts*1000); return 'limit · resets '+(s>86400?d.toLocaleDateString([],{weekday:'short'})+' ':'')+d.toLocaleTimeString([],{hour:'numeric',minute:'2-digit'}); }
  function ago(ts){ if(!ts) return 0; return Math.max(0, Math.floor(Date.now()/1000)-ts); }
  function agoTxt(s){ const m=Math.floor(s/60); return m>=60?(Math.floor(m/60)+'h'+(m%60)+'m'):(m>0?(m+'m'):(s+'s')); }
  const ico=(name,extra)=>'<i class="codicon codicon-'+name+(extra?' '+extra:'')+'"></i>';

  // Windows and WSL as pictures, any other computer by name; the tray draws the same ones (flyout.rs)
  const PLATS={Windows:[[0.5,0.5,5.6,5.6,0.4,'#2b9af3'],[6.4,0.5,11.5,5.6,0.4,'#2b9af3'],[0.5,6.4,5.6,11.5,0.4,'#2b9af3'],[6.4,6.4,11.5,11.5,0.4,'#2b9af3']],
    '🐧 WSL':[[3.3,0.3,8.7,7,2.7,'#66717f'],[2,3.8,10,11,3.4,'#66717f'],[3.7,5.2,8.3,10.6,2.2,'#ffffff'],[4.2,1.9,5.6,3.7,0.7,'#ffffff'],[6.4,1.9,7.8,3.7,0.7,'#ffffff'],[4.9,3.4,7.1,4.7,0.6,'#f5a623'],[1.9,10.2,5.4,11.7,0.7,'#f5a623'],[6.6,10.2,10.1,11.7,0.7,'#f5a623']]};
  function platIcon(text,tip){ const p=PLATS[text];
    if(!p) return '<span class="badge" title="'+esc(tip||text)+'">'+esc(text)+'</span>';
    const t=esc(tip||text.replace('🐧 ',''));
    return '<span class="plat" role="img" aria-label="'+t+'" title="'+t+'"><svg viewBox="0 0 12 12">'+p.map(b=>'<rect x="'+b[0]+'" y="'+b[1]+'" width="'+(b[2]-b[0]).toFixed(2)+'" height="'+(b[3]-b[1]).toFixed(2)+'" rx="'+b[4]+'" fill="'+b[5]+'"/>').join('')+'</svg></span>'; }

  function bar(lbl,p,resets){ const has=typeof p==='number'; const w=has?Math.min(100,Math.max(0,p)):0;
    return '<div class="bar" title="'+lbl+' limit '+(has?w+'%':'unknown')+(resets?(' · resets in '+rel(resets)):'')+'">'
      +'<span class="lbl">'+lbl+'</span><div class="track"><div class="fill" style="width:'+w+'%;background:'+col(w)+'"></div></div>'
      +'<span class="pct">'+(has?w+'%':'--')+'</span><span class="meta">'+(resets?rel(resets):'')+'</span></div>';
  }
  function renderLim(){
    const el=document.getElementById('lim');
    if(!accts || !accts.length){ el.innerHTML='<div class="none">'+(daemon.installed&&!daemon.running?'usage paused — daemon stopped':'waiting for usage…')+'</div>'; return; }
    const cur = ros.find(w=>w.current);
    el.innerHTML = accts.map(a=>{
      const same = a.email && accts.some(b=>b!==a && b.provider===a.provider && b.email===a.email);   // one login, two accounts
      const label = (a.provider==='codex'?'Codex · ':'') + (a.email ? a.email+(same?' ('+a.name+')':'') : a.name);
      const mine = cur && (a.ids||[]).some(i=>i.peer===(cur.peer||'') && i.name===(cur.account||'default'));
      const head = '<div class="acct'+(mine?' mine':'')+'" title="'+esc(label)+(mine?' · the selected session runs on this login':'')+'"><span class="who">'+esc(label)+'</span>'
        + (places?(a.places||[]).map(p=>platIcon(p)).join(''):'')+'</div>';
      if(a.nologin) return '<div class="acctblk">'+head+'<div class="none">not logged in</div></div>';
      const f=a.five_hour||{}, s=a.seven_day||{};
      if(typeof f.used!=='number' && typeof s.used!=='number') return '<div class="acctblk">'+head+'<div class="none" title="Its last numbers are from a period that is over. They return once a session runs on this login, or you sign in again.">no current usage</div></div>';
      const age = ago(a.ts); const stale = age >= 150;
      const bars = '<div class="'+(stale?'stale':'')+'">'+bar('5h', f.used, f.resets_at)+bar('7d', s.used, s.resets_at)+'</div>';
      const note = stale ? '<div class="staleNote" title="Live fetch failing (token expired / offline / rate-limited, or the daemon is stopped); showing last known.">'+ico('history')+' '+agoTxt(age)+' old</div>' : '';
      return '<div class="acctblk">'+head+bars+note+'</div>';
    }).join('');
  }

  function renderToolbar(){
    const d=document.getElementById('daemon');
    if(!daemon.installed){ d.style.display='none'; }
    else {
      d.style.display='';
      d.className='tb pill '+(daemon.running?'run':'off')+(daemon.busy?' busy':'');
      d.innerHTML = daemon.running
        ? '<span class="rest">'+ico('circle-filled','dot')+'<span class="t">Running</span></span><span class="act">'+ico('debug-stop')+'<span class="t">Stop</span></span>'
        : '<span class="rest">'+ico('circle-outline','dot')+'<span class="t">Stopped</span></span><span class="act">'+ico('play')+'<span class="t">Start</span></span>';
      d.title = daemon.running ? 'Daemon running — click to stop (sessions keep running)' : 'Daemon stopped — click to start (live status, git state, usage)';
    }
    const n = ros.filter(w=>w.active||w.lostAt).length;
    document.getElementById('activeTxt').textContent = 'Active · '+n;
    document.getElementById('active').classList.toggle('on', activeOnly);
    document.getElementById('filter').classList.toggle('on', statuses.size>0);
    document.getElementById('filterIco').className = 'codicon codicon-'+(statuses.size?'filter-filled':'filter');
    document.getElementById('search').classList.toggle('on', searchOpen);
    const ng=document.getElementById('newGroup'); ng.style.display = groupsData ? '' : 'none'; ng.disabled = !canEditGroups;
    ng.title = canEditGroups ? 'New group' : 'Start the daemon to edit groups';
    document.getElementById('searchRow').classList.toggle('open', searchOpen);
    const off=document.getElementById('daemonOff');
    off.innerHTML = (daemon.installed && !daemon.running)
      ? '<div class="daemonOff">'+ico('warning')+'<span class="msg">Daemon stopped — live status, git state and usage are paused.</span><button class="tb primary" id="startNow">'+ico('play')+'<span class="t">Start</span></button></div>' : '';
    const sn=document.getElementById('startNow'); if(sn) sn.onclick=()=>vsc.postMessage({cmd:'daemonToggle'});
    document.getElementById('roster').classList.toggle('dim', daemon.installed && !daemon.running);
  }

  function renderFilterMenu(){
    const m=document.getElementById('filterMenu');
    m.innerHTML = STATUS.map(s=>'<div class="mi'+(statuses.has(s[0])?' sel':'')+'" data-s="'+s[0]+'">'+ico('check','chk')+'<span style="color:'+s[3]+'">'+ico(s[1]==='Working'?'loading':s[2])+'</span><span>'+s[1]+'</span></div>').join('')
      + '<div class="msep"></div><div class="mi" data-s="">'+ico('clear-all')+'<span>Clear filter</span></div>';
    m.querySelectorAll('.mi').forEach(el=>el.onclick=(ev)=>{ ev.stopPropagation(); const s=el.dataset.s;
      if(!s) statuses.clear(); else if(statuses.has(s)) statuses.delete(s); else statuses.add(s);
      save(); renderFilterMenu(); renderRoster(); });
    const b=document.getElementById('filter'); m.style.left = b.offsetLeft+'px';
  }

  function matches(w){
    if(activeOnly && !w.active && !w.lostAt) return false;
    if(statuses.size && !statuses.has(w.status||'stopped')) return false;
    if(query){
      const hay=[w.slug,w.name,w.status,w.branch,w.plan,w.account,w.platform].join(' ').toLowerCase();
      return query.toLowerCase().split(/\\s+/).filter(Boolean).every(t=>hay.includes(t));
    }
    return true;
  }

  function wtRow(w, child){
    const s=w.unreachable ? ['','not connected to '+w.peer+' (as last seen)','debug-disconnect','var(--vscode-descriptionForeground)']
      : w.quietFor ? ['working','Idle? working, but no activity for '+agoTxt(w.quietFor),'question','var(--vscode-descriptionForeground)']
      : SMAP[w.status]||['','No status','circle-outline','var(--vscode-descriptionForeground)'];
    const g=GLYPH[w.status]||GLYPH.stopped;
    const git=(w.ahead?'<span class="ahead" title="'+w.ahead+' unpushed commit(s)">↑'+w.ahead+'</span>':'')+(w.dirty?'<span class="dirty" title="uncommitted changes">●</span>':'');
    const acctName = (w.account||'').replace(/^codex:/,'');
    const acct = (w.active && w.program==='codex') ? '<span class="badge" title="Codex session'+(acctName&&acctName!=='default'?' · account '+esc(acctName):'')+'">codex'+(acctName&&acctName!=='default'?' · '+esc(acctName):'')+'</span>'
      : (multiAcct && w.active && w.account && w.account!=='default') ? '<span class="badge" title="Claude account">'+esc(w.account)+'</span>' : '';
    const role = w.kind==='delegate' ? '<span class="badge" title="Delegator for '+esc(w.name)+': keeps its docs and research, and starts worktrees">delegator</span>' : '';
    const distro = (w.platform||'').indexOf('wsl:')===0 ? w.platform.slice(4) : '';
    const plat = w.badge ? platIcon(w.badge.text,w.badge.tip) : distro ? platIcon('🐧 WSL','Runs in WSL ('+distro+')') : '';
    const lim = w.status==='limited' ? limTxt(w.limitResetsAt,w.resumeAt) : '';
    const tip = w.slug+'/'+w.name+' — '+s[1]+(w.status==='merged'&&w.pr?' · PR #'+w.pr.number:'')+(lim?' · '+lim:'')+(distro?' · WSL '+distro:'')+(w.active?' · live session':'')+(w.branch?' · '+w.branch:'')+(w.plan?'\\n'+w.plan:'')+'\\nclick to open';
    const drag = groupsData && canEditGroups;
    const tk = w.ticket;
    const tkIco = !tk ? 'link' : tk.kind==='issue' ? (tk.state==='CLOSED'?'issue-closed':'issue-opened') : (tk.state==='MERGED'?'git-merge':'git-pull-request');
    // shown in the row and again among the hover actions, which cover the row's right end
    const msgp = w.msgPending ? '<span class="msgp" title="'+w.msgPending+' message'+(w.msgPending===1?'':'s')+' to or from this agent awaiting your approval — click to review"><i class="codicon codicon-comment-unresolved"></i>'+w.msgPending+'</span>' : '';
    return '<div class="row wt'+(child?' child':'')+(w.active?' live':'')+(w.unread?' unread':'')+(w.current?' current':'')+'" data-id="'+esc(w.id||'')+'" data-slug="'+esc(w.slug)+'" data-name="'+esc(w.name)+'" data-glyph="'+g+'" title="'+esc(tip)+'"'+(drag?' draggable="true"':'')+'>'
      +'<span class="st" style="color:'+s[3]+'">'+ico(s[2])+'</span>'
      +'<span class="nm">'+esc(w.name)+'</span>'+(groupsData&&w.kind!=='delegate'?'<span class="rb" title="repository">'+esc(w.slug.split('@')[0])+'</span>':'')+role+plat+acct
      +(w.lostAt?'<span class="badge lost" title="Its session ended unexpectedly '+esc(agoTxt(ago(w.lostAt)))+' ago (the daemon went down, or the process was killed). Click to resume the conversation.">session ended — resume</span>':'')
      +(w.resumedAt?'<span class="badge" title="Resumed '+esc(agoTxt(ago(w.resumedAt)))+' ago, after the daemon restarted">resumed</span>':'')
      +(lim?'<span class="badge" style="color:'+s[3]+'" title="'+esc(lim)+'">'+esc(lim.replace(/^limit · /,''))+'</span>':'')
      +msgp
      +(w.preview?'<i class="codicon codicon-file-media pv" title="Previews: open them in the Changes panel"></i>':'')
      +'<span class="res" data-r="'+esc(w.id||'')+'"></span><span class="cost" data-c="'+esc(w.id||'')+'"></span>'
      +(w.since?'<span class="git" title="On hold since '+esc(new Date(w.since*1000).toLocaleString())+'">'+(ago(w.since)>86400?Math.floor(ago(w.since)/86400)+'d':agoTxt(ago(w.since)))+'</span>':'')
      +'<span class="git">'+git+'</span>'
      +'<span class="acts">'+msgp
      +'<i class="codicon codicon-'+tkIco+' tkt" title="'+esc(tk?'#'+tk.n+' '+tk.title:'Link an issue or PR…')+'"></i>'
      +(w.active&&!w.unread?'<i class="codicon codicon-mail unr" title="Mark unread"></i>':'')
      +(multiAcct?'<i class="codicon codicon-arrow-swap acc" title="Continue on another account (Claude or Codex)…"></i>':'')
      +(w.status!=='hold'?'<i class="codicon codicon-debug-pause hold" title="Put on hold: ends the session and moves it to Held"></i>':'')
      +(w.active?'<i class="codicon codicon-debug-stop term danger" title="End session (worktree stays)"></i>':'')
      +(w.lostAt?'<i class="codicon codicon-close dis" title="Dismiss: take it off Active (its conversation can still be resumed)"></i>':'')
      +'<i class="codicon codicon-archive arch" title="Archive"></i>'
      +'<i class="codicon codicon-trash del danger" title="Delete worktree"></i>'
      +'</span></div>';
  }

  function renderPins(){
    const pin=(id,icon,label,sub,state)=>'<div class="row pin'+(state.active?' live':'')+(state.current?' current':'')+(state.unread?' unread':'')+'" id="'+id+'" title="'+esc(label+' — '+sub+' · click to open')+'">'
      +'<span class="st">'+ico(icon)+'</span><span class="nm">'+label+'<span class="sub">'+sub+'</span></span></div>';
    document.getElementById('pins').innerHTML = pin('pinAsst','hubot','Assistant','fleet manager',asstState) + pin('pinTerm','terminal','Terminal','dev base shell',termState);
    document.getElementById('pinAsst').onclick=()=>vsc.postMessage({cmd:'newAssistant'});
    document.getElementById('pinTerm').onclick=()=>vsc.postMessage({cmd:'newTerminal'});
  }

  function renderRoster(){
    renderToolbar(); renderPins();
    const shown = ros.filter(matches);
    const el=document.getElementById('roster');
    if(!ros.length){ el.innerHTML='<div class="none">No worktrees yet — click New to start a session.</div>'; return; }
    if(!shown.length){ el.innerHTML='<div class="none">No worktrees match the current filter.</div>'; return; }
    const byPrio=(rows)=>rows.sort((a,b)=>(PRIO[a.status]??9)-(PRIO[b.status]??9) || a.name.localeCompare(b.name));
    if(groupsData){
      // user-defined groups in their order, then Ungrouped; empty groups stay visible as drop targets
      // unless a filter is narrowing the list
      const filtering = activeOnly || statuses.size>0 || !!query;
      const known = new Set(groupsData.map(g=>g.id));
      // a delegator's workers render right under it, in its section, whatever their own group
      const shownIds = new Set(shown.map(w=>w.id));
      const kids = {}; shown.forEach(w=>{ if(w.parent && w.parent!==w.id && shownIds.has(w.parent)) (kids[w.parent]=kids[w.parent]||[]).push(w); });
      const byG = {}; shown.forEach(w=>{ if(w.parent && kids[w.parent]) return; const g = w.group && known.has(w.group) ? w.group : ''; (byG[g]=byG[g]||[]).push(w); });
      const rowsHtml=(rows)=>byPrio(rows).map(w=>wtRow(w)+byPrio(kids[w.id]||[]).map(k=>wtRow(k,true)).join('')).join('');
      const sec=(id,name,collapsed,rows,editable)=>{
        if(filtering && !rows.length) return '';
        const hdr='<div class="ghdr" data-g="'+esc(id)+'"'+(editable&&canEditGroups?' draggable="true"':'')+' title="'+esc(name)+(collapsed?' — click to expand':' — click to collapse')+'">'
          +ico(collapsed?'chevron-right':'chevron-down')+'<span class="gn">'+esc(name)+'</span><span class="n">'+rows.reduce((n,w)=>n+1+(kids[w.id]||[]).length,0)+'</span>'
          +(editable&&canEditGroups?'<span class="gacts"><i class="codicon codicon-edit gren" title="Rename"></i><i class="codicon codicon-trash gdel danger" title="Delete group"></i></span>':'')+'</div>';
        if(collapsed) return hdr;
        return hdr+'<div class="gbody" data-g="'+esc(id)+'">'+(rows.length?rowsHtml(rows):'<div class="gempty">'+(canEditGroups?'Drag worktrees here':'Empty')+'</div>')+'</div>';
      };
      el.innerHTML = groupsData.map(g=>sec(g.id,g.name,g.collapsed,byG[g.id]||[],true)).join('')
        + (sections ? boardSections(byG['']||[], rowsHtml, filtering) : sec('', 'Ungrouped', ungroupedCollapsed, byG['']||[], false));
      wireGroups(el); if(sections) wireSections(el);
    } else {
      // legacy (no daemon installed): grouped by repo
      const groups={}; shown.forEach(w=>{ (groups[w.slug]=groups[w.slug]||[]).push(w); });
      el.innerHTML = Object.keys(groups).sort((a,b)=>a.localeCompare(b)).map(slug=>{
        const rows=byPrio(groups[slug]);
        return '<div class="sect">'+esc(slug)+'<span class="n">'+rows.length+'</span></div>'+rows.map(w=>wtRow(w)).join('');
      }).join('');
    }
    const on=(sel,cmd)=>el.querySelectorAll(sel).forEach(x=>x.onclick=(ev)=>{ ev.stopPropagation(); const p=x.closest('.wt'); vsc.postMessage({cmd,slug:p.dataset.slug,name:p.dataset.name}); });
    el.querySelectorAll('.wt').forEach(x=>x.onclick=()=>vsc.postMessage({cmd:'open',slug:x.dataset.slug,name:x.dataset.name,glyph:x.dataset.glyph}));
    on('.arch','archive'); on('.del','delete'); on('.term','terminate'); on('.unr','markunread'); on('.acc','switchAccount'); on('.tkt','ticket'); on('.pv','preview'); on('.hold','hold'); on('.dis','dismissLost');
    el.querySelectorAll('.msgp').forEach(x=>x.onclick=(ev)=>{ ev.stopPropagation(); vsc.postMessage({cmd:'reviewMessages', worktree:x.closest('.wt').dataset.id}); });
    renderRes(); renderCosts(); syncSpin(el);
  }

  // re-rendered spinners restart at 0°; offset each onto a shared clock so the rotation never jumps
  function syncSpin(root){
    const now=performance.now();
    root.querySelectorAll('.codicon-modifier-spin').forEach(x=>{
      const ms=parseFloat(getComputedStyle(x).animationDuration)*1000;
      if(ms>0) x.style.animationDelay=-(now%ms)+'ms';
    });
  }

  // worktrees in none of your own groups: a section per project/repo, its columns in the board's order, then Held
  function boardSections(rows, html, filtering){
    const held=rows.filter(w=>w.status==='hold').sort((a,b)=>(b.since||0)-(a.since||0)), by={};
    rows.filter(w=>w.status!=='hold').forEach(w=>{ (by[w.section]=by[w.section]||[]).push(w); });
    const head=(k,label,n,extra)=>'<div class="ghdr fold" data-k="'+esc(k)+'">'+ico(folded[k]?'chevron-right':'chevron-down')+'<span class="gn">'+esc(label)+'</span>'+(extra||'')+'<span class="n">'+n+'</span></div>';
    const label=k=>(sections[k]||{}).label||k;
    const rank=k=>(sections[k]||{}).rank||1e9, pin=w=>w.name.toLowerCase()==='planning'?0:1;
    return Object.keys(by).sort((a,b)=>rank(a)-rank(b)||label(a).localeCompare(label(b))).map(k=>{
      const s=sections[k]||{}, all=by[k];
      let h=head(k,label(k),all.length); if(folded[k]) return h;
      if(!s.columns) return h+'<div class="fbody">'+html(all)+'</div>';
      return h+s.columns.map(c=>{
        const rs=all.filter(w=>w.board===c), ck=k+'|'+c;
        if(!rs.length && (s.project || filtering)) return '';
        if(s.project) rs.sort((a,b)=>(pin(a)-pin(b))||(a.order-b.order)||a.name.localeCompare(b.name));
        return '<div class="bcol" data-section="'+esc(k)+'" data-column="'+(s.project?'':esc(c))+'" style="border-left-color:'+esc((s.colors||{})[c]||'#8b949e')+'">'
          +'<div class="bhead fold" data-k="'+esc(ck)+'">'+ico(folded[ck]?'chevron-right':'chevron-down')+'<span class="bdot" style="background:'+esc((s.colors||{})[c]||'#8b949e')+'"></span>'+esc(c)+'<span class="bn">'+rs.length+'</span>'
          +(rs.some(w=>w.unread)?'<span class="bun" title="Something here is waiting for you">●</span>':'')
          +(rs.length&&k!=='scratch'?'<i class="codicon codicon-archive barch" title="Archive all '+rs.length+' in '+esc(c)+'"></i>':'')+'</div>'
          +(folded[ck]?'':(s.project?rs.map(w=>wtRow(w)).join(''):html(rs)))+'</div>';
      }).join('');
    }).join('') + (held.length ? head('held','Held',held.length)+(folded.held?'':'<div class="fbody">'+held.map(w=>wtRow(w)).join('')+'</div>') : '');
  }
  function wireSections(el){
    el.querySelectorAll('.fold').forEach(h=>{ h.onclick=()=>{ const k=h.dataset.k; if(folded[k]) delete folded[k]; else folded[k]=1; save(); renderRoster(); }; });
    el.querySelectorAll('.barch').forEach(b=>{ b.onclick=e=>{ e.stopPropagation(); const [k,c]=b.parentNode.dataset.k.split('|');
      vsc.postMessage({cmd:'archiveAll',column:c,items:ros.filter(w=>w.section===k&&w.board===c&&w.status!=='hold').map(w=>({slug:w.slug,name:w.name}))}); }; });
    el.querySelectorAll('.bcol[data-column]').forEach(c=>{   // your own columns take a drop; a project's are GitHub's
      if(!c.dataset.column) return;
      c.addEventListener('dragover',e=>{ if([...e.dataTransfer.types].includes(DT_WT)){ e.preventDefault(); c.classList.add('drop'); } });
      c.addEventListener('dragleave',()=>c.classList.remove('drop'));
      c.addEventListener('drop',e=>{ e.preventDefault(); c.classList.remove('drop'); const w=ros.find(r=>r.id===e.dataTransfer.getData(DT_WT));
        if(w && w.section===c.dataset.section) vsc.postMessage({cmd:'column',slug:w.slug,name:w.name,column:c.dataset.column}); });
    });
  }

  let costs={};
  function renderCosts(){
    const usd=x=>'$'+(x<10?x.toFixed(2):Math.round(x).toLocaleString('en-US'));
    const n=x=>x>=1e9?(x/1e9).toFixed(1)+'B':x>=1e6?(x/1e6).toFixed(1)+'M':x>=1e3?Math.round(x/1e3)+'K':String(x);
    document.querySelectorAll('.cost[data-c]').forEach(el=>{
      const c=costs[el.dataset.c];
      if(!c || !c.replies){ el.textContent=''; el.removeAttribute('title'); return; }
      el.textContent=usd(c.cost);
      el.title='Tokens at API list prices (a Claude subscription is not billed per token)\\ntotal '+usd(c.cost)+' · today '+usd(c.today)+' · 7 days '+usd(c.week)
        +(c.subagents?'\\nof which subagents '+usd(c.subagents):'')
        +'\\n'+n(c.output)+' output · '+n(c.input+c.cache_write)+' new input · '+n(c.cache_read)+' re-read from cache';
    });
  }

  // inline cpu/mem on rows whose sessions use notable resources; idle rows stay clean
  const RES_CPU=5, RES_MEM=1536;   // percent of all cores, MB
  function renderRes(){
    const ps=(mon&&mon.ps)||{};
    const gb=x=>x>=1024?(x/1024).toFixed(1)+'G':Math.round(x)+'M';
    document.querySelectorAll('.res[data-r]').forEach(el=>{
      const r=ps[el.dataset.r];
      if(!r || (r.cpu<RES_CPU && r.mem<RES_MEM)){ if(el.textContent){ el.textContent=''; el.removeAttribute('title'); } return; }
      el.textContent=Math.round(r.cpu)+'% · '+gb(r.mem);
      el.classList.toggle('hot', r.cpu>=25);
      el.title='CPU '+r.cpu.toFixed(1)+'% of all cores · memory '+gb(r.mem)+' (private '+gb(r.priv)+') · '+r.procs+' processes'
        +((r.rd||r.wr)?' · disk read '+gb(r.rd/1048576)+'/s, write '+gb(r.wr/1048576)+'/s':'')
        +(r.top.length?'\\n'+r.top.map(p=>p.name+'  '+p.cpu_pct.toFixed(1)+'%  '+gb(p.mem_mb)).join('\\n'):'')
        +(r.vm?'\\nWSL VM (shared by every WSL session): '+r.vm.cpu_pct.toFixed(1)+'% · '+gb(r.vm.mem_mb):'');
    });
  }

  // group headers: collapse, rename, delete; drag rows onto a group, drag headers to reorder
  const DT_WT='application/x-wtd-worktree', DT_GRP='application/x-wtd-group';
  function wireGroups(el){
    el.querySelectorAll('.ghdr').forEach(h=>{
      const id=h.dataset.g;
      h.onclick=(ev)=>{
        if(ev.target.closest('.gren')){ ev.stopPropagation(); vsc.postMessage({cmd:'groupRename', id}); return; }
        if(ev.target.closest('.gdel')){ ev.stopPropagation(); vsc.postMessage({cmd:'groupDelete', id}); return; }
        if(!id){ ungroupedCollapsed=!ungroupedCollapsed; save(); renderRoster(); return; }
        const g=groupsData.find(x=>x.id===id); if(!g) return;
        g.collapsed=!g.collapsed; renderRoster();   // optimistic; the daemon's push confirms it
        if(canEditGroups) vsc.postMessage({cmd:'groupCollapse', id, collapsed:g.collapsed});
      };
      h.addEventListener('dragstart', e=>{ e.dataTransfer.setData(DT_GRP, id); e.dataTransfer.effectAllowed='move'; });
    });
    el.querySelectorAll('.row.wt[draggable]').forEach(r=>{
      r.addEventListener('dragstart', e=>{ e.dataTransfer.setData(DT_WT, r.dataset.id); e.dataTransfer.effectAllowed='move'; r.classList.add('dragging'); });
      r.addEventListener('dragend', ()=>r.classList.remove('dragging'));
    });
    if(!canEditGroups) return;
    el.querySelectorAll('.ghdr,.gbody').forEach(t=>{
      const g=t.dataset.g;
      t.addEventListener('dragover', e=>{
        const types=[...e.dataTransfer.types];
        const ok = types.includes(DT_WT) || (types.includes(DT_GRP) && t.classList.contains('ghdr') && g);
        if(ok){ e.preventDefault(); e.dataTransfer.dropEffect='move'; t.classList.add('drop'); }
      });
      t.addEventListener('dragleave', ()=>t.classList.remove('drop'));
      t.addEventListener('drop', e=>{
        t.classList.remove('drop'); e.preventDefault();
        const wt=e.dataTransfer.getData(DT_WT);
        if(wt){ vsc.postMessage({cmd:'groupAssign', worktree:wt, group:g||null}); return; }
        const moving=e.dataTransfer.getData(DT_GRP);
        if(moving && g && moving!==g){
          const ids=groupsData.map(x=>x.id).filter(x=>x!==moving);
          ids.splice(ids.indexOf(g), 0, moving);   // drop onto a header → insert before it
          vsc.postMessage({cmd:'groupReorder', ids});
        }
      });
    });
  }

  function renderMonitor(){
    const el=document.getElementById('mon'); if(!el) return;
    if(!mon){ el.innerHTML='<div class="none">'+(daemon.installed&&!daemon.running?'paused — daemon stopped':'…')+'</div>'; return; }
    const gb=x=>(x/1024).toFixed(1);
    const cpuPct = mon.ncpu>0?Math.min(100,Math.round(mon.acpu/mon.ncpu)):0;
    const memPct = mon.mt>0?Math.min(100,Math.round(mon.amem*100/mon.mt)):0;
    const sysPct = mon.mt>0?Math.round(mon.msys*100/mon.mt):0;
    const cores  = (mon.acpu/100).toFixed(1);
    const stat=(k,v,t)=>'<span class="stat" title="'+t+'"><span class="sk">'+k+'</span><span class="sv">'+v+'</span></span>';
    const mbar=(lbl,pct,meta,title)=>'<div class="bar" title="'+title+'"><span class="mlbl">'+lbl+'</span><div class="track"><div class="fill" style="width:'+pct+'%;background:'+col(pct)+'"></div></div><span class="pct">'+pct+'%</span><span class="meta">'+meta+'</span></div>';
    el.innerHTML = '<div class="statline">'+stat('sessions', mon.sess, 'fleet sessions running')+stat('agents', mon.nag, 'interactive agents')+stat('reviews', mon.rev, 'review workers')+'</div>'
      + mbar('cpu', cpuPct, cores+'/'+mon.ncpu+'c', 'Agents: '+cores+' of '+mon.ncpu+' cores ('+cpuPct+'% of CPU)')
      + mbar('mem', memPct, gb(mon.amem)+'G', 'Agents using '+gb(mon.amem)+' GB ('+memPct+'% of '+gb(mon.mt)+'G) · system '+gb(mon.msys)+'/'+gb(mon.mt)+'G ('+sysPct+'%)')
      + topLine();
  }
  function topLine(){
    if(!mon.rated) return '';
    const ps=mon.ps||{}, ids=Object.keys(ps).sort((a,b)=>ps[b].cpu-ps[a].cpu);
    const t=ids.length&&ps[ids[0]].cpu>=1?ids[0]:null;
    const lead=t?'top: '+esc(t.split('/').pop())+' '+ps[t].cpu.toFixed(0)+'%'+(ps[t].top[0]?' ('+esc(ps[t].top[0].name.replace(/[.]exe$/i,''))+')':''):'fleet idle';
    const o=mon.other&&(mon.other.cpu_pct>=5||mon.other.mem_mb>=2048)?' · outside: '+esc(mon.other.name.replace(/[.]exe$/i,''))+' '+mon.other.cpu_pct.toFixed(0)+'%':'';
    return '<div class="topline" title="system CPU '+mon.scpu.toFixed(0)+'% · click for details">'+lead+o+' · sys '+mon.scpu.toFixed(0)+'%</div>';
  }

  // --- toolbar wiring ---
  document.getElementById('daemon').onclick=()=>vsc.postMessage({cmd:'daemonToggle'});
  document.getElementById('mon').onclick=()=>vsc.postMessage({cmd:'resources'});
  document.getElementById('active').onclick=()=>{ activeOnly=!activeOnly; save(); renderRoster(); };
  document.getElementById('search').onclick=()=>{ searchOpen=!searchOpen; if(!searchOpen){ query=''; document.getElementById('q').value=''; } save(); renderRoster(); if(searchOpen) document.getElementById('q').focus(); };
  const q=document.getElementById('q'); q.value=query;
  q.oninput=()=>{ query=q.value; save(); renderRoster(); };
  q.onkeydown=(e)=>{ if(e.key==='Escape'){ searchOpen=false; query=''; q.value=''; save(); renderRoster(); } };
  document.getElementById('filter').onclick=(ev)=>{ ev.stopPropagation(); const m=document.getElementById('filterMenu'); const open=!m.classList.contains('open'); if(open) renderFilterMenu(); m.classList.toggle('open', open); };
  document.addEventListener('click', ()=>document.getElementById('filterMenu').classList.remove('open'));
  document.getElementById('more').onclick=()=>vsc.postMessage({cmd:'more'});
  document.getElementById('newGroup').onclick=()=>vsc.postMessage({cmd:'groupNew'});
  document.getElementById('settings').onclick=()=>vsc.postMessage({cmd:'settings'});
  document.getElementById('add').onclick=()=>vsc.postMessage({cmd:'newAgent'});

  let upd=null;
  function renderUpd(){
    const el=document.getElementById('updBanner'), u=upd;
    if(!u){ el.innerHTML=''; return; }
    const v=esc(u.version||'');
    const txt={reload:'WorkTreeDev updated to '+v+' — reload to load the new extension.', ready:'WorkTreeDev '+v+' is ready to install.',
      applying:'Updating to '+v+'…', downloading:'Downloading WorkTreeDev '+v+(u.pct!=null?' — '+u.pct+'%':'')+'…'}[u.kind]||'';
    const btn=u.kind==='reload'?'<button class="tb primary" id="updBtn">'+ico('refresh')+'<span class="t">Reload window</span></button>'
      :u.kind==='ready'?'<button class="tb primary" id="updBtn">'+ico('debug-restart')+'<span class="t">Restart to update</span></button>':'';
    el.innerHTML='<div class="updBanner">'+ico(u.kind==='applying'||u.kind==='downloading'?'sync':'cloud-download')+'<span class="msg">'+txt+'</span>'+btn+'</div>';
    const b=document.getElementById('updBtn'); if(b) b.onclick=()=>vsc.postMessage({cmd:u.kind==='reload'?'reloadWindow':'restartToUpdate'});
  }
  window.addEventListener('message', e => {
    const m=e.data; if(!m) return;
    if(m.type==='update'){ upd=m.u; renderUpd(); }
    else if(m.type==='limits'){ accts=m.accounts||[]; places=!!m.places; renderLim(); }
    else if(m.type==='roster'){ ros=(m.rows||[]).map(asMerged); asstState=m.assistant||{}; termState=m.terminal||{}; multiAcct=!!m.multiAccount;
      groupsData=m.groups||null; sections=m.sections||null; canEditGroups=!!m.canEditGroups; renderRoster(); renderLim(); }
    else if(m.type==='costs'){ costs=Object.fromEntries((m.rows||[]).map(r=>[r.id,r])); renderCosts(); }
    else if(m.type==='monitor'){ mon=m.m; renderMonitor(); renderRes(); }
    else if(m.type==='daemon'){ daemon={installed:!!m.installed, running:!!m.running, busy:!!m.busy}; renderRoster(); renderLim(); renderMonitor(); }
  });
  renderRoster();
  setInterval(renderLim, 15000);   // keep the reset countdown ticking
  vsc.postMessage({cmd:'ready'});  // handshake: the host replays full state once this script is live
</script></body></html>`;
  }
}



// ---------------------------------------------------------------------------------------------------
// New Session: account → repo → work item → branch name (→ group). A native multi-step Quick Pick.

// `wtd <args>` → parsed JSON from its last stdout line (error text from stderr)
// unix seconds → "5m ago" / "3h ago" / "2d ago"
function fmtAge(ts) {
  const m = Math.max(0, Math.floor((Date.now() / 1000 - ts) / 60));
  return m < 60 ? m + 'm ago' : m < 1440 ? Math.floor(m / 60) + 'h ago' : Math.floor(m / 1440) + 'd ago';
}

function wtdJson(args) {
  return new Promise((resolve, reject) => {
    cp.execFile(wtdExe(), args, { windowsHide: true, maxBuffer: 16 * 1024 * 1024 }, (e, so, se) => {
      if (e) return reject(new Error(((se || '').trim().split('\n').pop() || e.message).replace(/^wtd \S+: /, '')));
      try { resolve(JSON.parse((so || '').trim().split('\n').pop() || 'null')); } catch (x) { reject(x); }
    });
  });
}

// the local docs site (`wtd docs`), served by the daemon and shown in the browser
function docsShow(url) {
  if (url) vscode.env.openExternal(vscode.Uri.parse(url));
  else vscode.window.showWarningMessage("Docs aren't being served. Start (or restart) the daemon from the fleet panel.");
}
async function docsOpen() {
  try {
    const items = wtdJson(['docs', 'ls', '--json']).then((l) => l.map((d) => ({ label: '$(book) ' + d.title, description: d.slug, detail: d.description, d }))
      .concat({ label: '$(add) New document…', alwaysShow: true }));
    const it = await vscode.window.showQuickPick(items, { title: 'Open a document', placeHolder: 'Opens in the browser', matchOnDescription: true, matchOnDetail: true });
    if (it) it.d ? docsShow(it.d.url) : await docsNew();
  } catch (e) { vscode.window.showErrorMessage('Docs: ' + e.message); }
}
function daylogOpen() {
  wtdRun(['docs', 'url', 'daylog'], {}, (e, so) => docsShow(e ? '' : so.trim()));
}
async function docsNew() {
  const title = ((await vscode.window.showInputBox({ title: 'New document (1/2)', prompt: 'Title' })) || '').trim();
  if (!title) return;
  const slug = await vscode.window.showInputBox({ title: 'New document (2/2)', prompt: 'Folder name and address: lowercase letters, digits, - and _ (or group/name)',
    value: title.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 64),
    validateInput: (v) => (/^[a-z0-9][a-z0-9_-]{0,63}(\/[a-z0-9][a-z0-9_-]{0,63})?$/.test(v) ? null : 'Use lowercase letters, digits, - and _') });
  if (!slug) return;
  try {
    const d = await wtdJson(['docs', 'new', '--json', slug, title.replace(/^-+/, '')]);
    await vscode.window.showTextDocument(vscode.Uri.file(d.path));
    docsShow(d.url);
  } catch (e) { vscode.window.showErrorMessage('Docs: ' + e.message); }
}

// what a worktree's github-issue-spec.md is about, from the header `wtd ticket sync` writes → {kind,n,title,state} | null
const _tickets = new Map();
function ticketOf(wtPath) {
  if (!wtPath) return null;
  const at = (f) => { const p = path.join(wtPath, f); try { return { file: p, mtime: fs.statSync(p).mtimeMs }; } catch { _tickets.delete(p); return null; } };
  const found = at('github-issue-spec.md') || at('.claude-ticket.md');   // the second is its name in older versions
  if (!found) return null;
  const { file, mtime } = found;
  const hit = _tickets.get(file);
  if (hit && hit.mtime === mtime) return hit.t;
  let t = null;
  try {
    const md = fs.readFileSync(file, 'utf8');
    let m = md.match(/^# #(\d+) (.*)\r?\n\r?\n- Issue · \*\*(\w+)\*\*/);
    if (m) t = { kind: 'issue', n: m[1], title: m[2], state: m[3] };
    else if ((m = md.match(/^## Pull request #(\d+) — (.*)\r?\n\r?\n- (\w+) ·/m))) t = { kind: 'pr', n: m[1], title: m[2], state: m[3] };
  } catch {}
  _tickets.set(file, { mtime, t });
  return t;
}

const BACK = Symbol('back');

const _icons = new Map();
// a coloured icon for a Quick Pick item
function pickIcon(shape, color) {
  const k = shape + ' ' + color;
  if (!_icons.has(k)) { const i = pi.icon(shape, color); _icons.set(k, { dark: vscode.Uri.parse(i.dark), light: vscode.Uri.parse(i.light) }); }
  return _icons.get(k);
}

// One wizard step. `items` may be a promise (shown busy until it resolves). `pinned(filter)` may return an
// item (with a `key`) to show on top for what was typed, such as a pasted ticket; its `load` promise
// resolves to fields to merge in later. Resolves with the chosen item, BACK, or undefined (dismissed).
function wizardPick({ title, step, total, placeholder, items, active, pinned }) {
  return new Promise((resolve) => {
    const qp = vscode.window.createQuickPick();
    let done = false; const finish = (v) => { if (!done) { done = true; resolve(v); qp.hide(); } };
    Object.assign(qp, { title, step, totalSteps: total, placeholder, matchOnDescription: true, matchOnDetail: true, ignoreFocusOut: true });
    if (step > 1) qp.buttons = [vscode.QuickInputButtons.Back];
    let list = [], top = null;
    const show = () => { qp.items = top ? [top, ...list] : list; if (top) qp.activeItems = [top]; };
    const setItems = (l) => {
      list = l; show();
      const a = !top && active && l.find(active);
      if (a) qp.activeItems = [a];
    };
    if (pinned) qp.onDidChangeValue((v) => {
      const it = pinned(v);
      if ((it && it.key) === (top && top.key)) return;
      top = it; show();
      if (it && it.load) it.load.then((more) => { if (more && top === it && !done) { top = Object.assign({}, it, more); show(); } });
    });
    if (items && typeof items.then === 'function') {
      qp.busy = true; list = [{ label: '$(loading~spin) Loading…', alwaysShow: true, _loading: true }]; show();
      items.then((l) => { if (!done) { qp.busy = false; setItems(l); } },
                 (e) => { if (!done) { qp.busy = false; setItems([{ label: '$(warning) ' + e.message, alwaysShow: true, _error: true }]); } });
    } else setItems(items);
    qp.onDidAccept(() => { const it = qp.selectedItems[0]; if (it && !it._loading && !it._error && it.kind !== vscode.QuickPickItemKind.Separator) finish(it); });
    qp.onDidTriggerButton((b) => { if (b === vscode.QuickInputButtons.Back) finish(BACK); });
    qp.onDidHide(() => { finish(undefined); qp.dispose(); });
    qp.show();
  });
}

function wizardInput({ title, step, total, value, prompt, validate, selection }) {
  return new Promise((resolve) => {
    const ib = vscode.window.createInputBox();
    let done = false; const finish = (v) => { if (!done) { done = true; resolve(v); ib.hide(); } };
    Object.assign(ib, { title, step, totalSteps: total, value, prompt, ignoreFocusOut: true, buttons: [vscode.QuickInputButtons.Back] });
    if (selection) ib.valueSelection = selection;
    ib.onDidChangeValue((v) => { ib.validationMessage = validate ? validate(v) : undefined; });
    ib.validationMessage = validate ? validate(value) : undefined;
    ib.onDidAccept(() => { if (!(validate && validate(ib.value) && validate(ib.value).severity !== vscode.InputBoxValidationSeverity.Warning)) finish(ib.value.trim()); });
    ib.onDidTriggerButton(() => finish(BACK));
    ib.onDidHide(() => { finish(undefined); ib.dispose(); });
    ib.show();
  });
}

function slugify(t, max) {
  return String(t || '').toLowerCase().replace(/[`'"]/g, '').replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, max).replace(/-+$/, '');
}

// fix/… for bugs, docs/… for docs, feat/… otherwise; issue number first so branches sort by issue
function branchFor(item) {
  const labels = (item.labels || []).join(' ').toLowerCase();
  const type = /bug|fix|regression|crash/.test(labels) ? 'fix' : /doc/.test(labels) ? 'docs' : 'feat';
  const s = slugify(item.title, 40);
  return type + '/' + (item.number ? item.number + (s ? '-' + s : '') : s);
}

function validBranch(v) {
  v = (v || '').trim();
  if (!v) return 'Enter a branch name';
  if (!/^[A-Za-z0-9._\/-]+$/.test(v)) return 'Use letters, digits, . _ - and /';
  if (/^[\/.]|\/$|\.\.|\/\/|\.lock$|@\{/.test(v)) return 'Not a valid git branch name';
  return null;
}

function usageText(u) {
  if (!u) return '';
  const p = (l) => (l && typeof l.used === 'number' ? Math.round(l.used) + '%' : '--');
  const worst = Math.max(...[u.five_hour, u.seven_day].map((l) => (l && typeof l.used === 'number' ? l.used : -1)));
  return (worst < 0 ? '' : pi.usageDot(worst) + ' ') + '5h ' + p(u.five_hour) + ' · 7d ' + p(u.seven_day);
}

function issueMarkdown(item, detail) {
  const ref = item.number ? '#' + item.number : '';
  const title = (detail && detail.title) || item.title;
  const head = item.url ? '[' + (ref ? ref + ' ' : '') + title + '](' + item.url + ')' : (ref ? ref + ' ' : '') + title;
  const lines = ['**Work item:** ' + head + (item.repo ? ' — ' + item.repo : ''), ''];
  if ((item.labels || []).length) lines.push('Labels: ' + item.labels.join(', '), '');
  if (item.number) lines.push('When this work is ready for a PR, include `Closes ' + (item.repo ? item.repo : '') + '#' + item.number + '` in pr-notes.md.', '');
  const body = ((detail && detail.body) || '').trim();
  if (body) lines.push('### Issue description', '', body.length > 8000 ? body.slice(0, 8000) + '\n\n… (truncated — see the issue)' : body, '');
  return lines.join('\n');
}

// the "Start on o/r#n" item for a pasted issue or PR link; `shows` caches `wtd issues show` per ref
function ticketPick(text, shows, describe) {
  const t = ns.parseTicket(text);
  if (!t) return null;
  const ref = t.repo + '#' + t.number;
  if (!shows.has(ref)) shows.set(ref, wtdJson(['issues', 'show', t.repo, String(t.number)]));
  return { key: ref, iconPath: pickIcon('link', 'blue'), label: 'Start on ' + ref, description: describe(t), alwaysShow: true, ticket: t,
    load: shows.get(ref).then((d) => (d && d.title ? { label: 'Start on ' + ref + ' — ' + d.title } : null),
      (e) => ({ detail: '$(warning) ' + e.message })) };
}

async function ticketItem(t, shows) {
  const ref = t.repo + '#' + t.number;
  try {
    const d = await vscode.window.withProgress({ location: vscode.ProgressLocation.Window, title: 'Loading ' + ref }, () => shows.get(ref));
    return { kind: 'issue', number: t.number, title: d.title || '', labels: d.labels || [], url: d.url || t.url, repo: t.repo };
  } catch (e) {
    shows.delete(ref);
    vscode.window.showErrorMessage('Couldn’t load ' + ref + ': ' + e.message);
    return null;
  }
}

// Add a repo without leaving New Session: clone `src` ({url, name, github}), or ask for a URL first, or
// (`local`) create an empty one. → the new slug | BACK (failed or backed out) | undefined (dismissed)
async function addRepoInline(T, repos, { src, local } = {}) {
  const taken = repos.map((r) => r.slug);
  for (;;) {
    let source = src;
    if (!source && !local) {
      const v = await wizardInput({ title: T, step: 2, total: 4, value: '', prompt: 'A GitHub URL, owner/repo, or any git URL to clone',
        validate: (x) => (ns.parseRepoSource(x) ? null : 'Enter a git URL or owner/repo') });
      if (!v || v === BACK) return v;
      source = ns.parseRepoSource(v);
    }
    const slug = await wizardInput({ title: T, step: 2, total: 4, value: local ? '' : ns.proposeSlug(source.name, taken),
      prompt: local ? 'Name for the new local repo' : 'Name for ' + (source.github || source.url) + ' in WorkTreeDev',
      validate: (x) => ns.validSlug(x, taken) });
    if (slug === BACK) { if (src || local) return BACK; continue; }
    if (!slug) return undefined;
    const args = local ? ['repo', 'add', '--new', slug] : ['repo', 'add', slug, source.url];
    try {
      await vscode.window.withProgress({ location: vscode.ProgressLocation.Notification, title: local ? 'Creating ' + slug : 'Cloning ' + (source.github || source.url) },
        (prog) => wtdStream(wtdExe(), args, (line) => prog.report({ message: line })));
      return slug;
    } catch (e) {
      vscode.window.showErrorMessage('Couldn’t add ' + slug + ': ' + e.message);
      return BACK;
    }
  }
}

async function newSessionWizard(dev) {
  const T = 'New Session';
  const usage = new Map(((dev.daemon && dev.daemon.accounts) || []).map((a) => [a.name, a]));
  const accountsP = wtdJson(['account', 'ls']);
  let reposP = wtdJson(['repo', 'ls']);
  const platformsP = wtdJson(['platforms']).catch(() => []);
  const platformCfgP = wtdJson(['config', 'platform']).catch(() => ({}));
  const shows = new Map();
  const st = { step: 1 };
  for (;;) {
    if (st.step === 1) {
      const accts = await accountsP.catch(() => []);
      const items = [];
      for (const prov of ['claude', 'codex']) {
        const list = accts.filter((a) => a.provider === prov);
        if (!list.length) continue;
        items.push({ label: prov === 'claude' ? 'Claude' : 'Codex', kind: vscode.QuickPickItemKind.Separator });
        for (const a of list) items.push({
          iconPath: !a.logged_in ? pickIcon(prov === 'claude' ? 'sparkle' : 'hex', 'gray') : prov === 'claude' ? pickIcon('sparkle', 'claude') : pickIcon('hex', 'teal'),
          label: a.name + (a.logged_in ? '' : ' $(circle-slash)'),
          description: [a.email, a.plan, a.logged_in ? usageText(usage.get(prov === 'codex' ? 'codex:' + a.name : a.name)) : ''].filter(Boolean).join(' · '),
          detail: !a.logged_in ? 'Not logged in — log in from Settings → Accounts' : (a.roles || []).includes('dev') ? 'Default for new sessions' : undefined,
          acct: a,
        });
      }
      const it = await wizardPick({ title: T, step: 1, total: 4, placeholder: 'Run the session under which account?', items,
        active: (i) => i.acct && (i.acct.roles || []).includes('dev') });
      if (!it || it === BACK) return;
      if (!it.acct.logged_in) { vscode.window.showWarningMessage(it.acct.provider + ' account "' + it.acct.name + '" is not logged in.', 'Open Settings').then((c) => { if (c) dev._openSettings && dev._openSettings(); }); continue; }
      st.account = it.acct; st.step = 2; continue;
    }
    if (st.step === 2) {
      const repos = await reposP.catch(() => []);
      const items = repos.map((r) => ({ iconPath: pickIcon('repo', pi.hue(r.slug)), label: r.slug, description: r.github_detected || (r.local_only ? 'local repo' : r.url),
        detail: [r.worktrees ? r.worktrees + ' worktree' + (r.worktrees === 1 ? '' : 's') : '', r.base || r.default_branch, r.wsl && '🐧 ' + r.wsl].filter(Boolean).join(' · '), repo: r }));
      items.push({ label: '', kind: vscode.QuickPickItemKind.Separator },
        { iconPath: pickIcon('bulb', 'yellow'), label: 'Planning agent', description: 'no repo yet — scope a new app', plan: true },
        { iconPath: pickIcon('plus', 'green'), label: 'Add a repository…', description: 'clone from GitHub or any git URL', add: true },
        { iconPath: pickIcon('folder', 'teal'), label: 'New local repo…', description: 'empty, no remote', local: true },
        { label: '$(gear) Manage repositories in Settings', settings: true });
      const it = await wizardPick({ title: T, step: 2, total: 4, placeholder: 'Which repository? Or paste an issue or PR link', items,
        active: (i) => st.repo && i.repo && i.repo.slug === st.repo.slug,
        pinned: (v) => ticketPick(v, shows, (t) => { const r = ns.repoFor(repos, t.repo); return r ? r.slug : 'clones ' + t.repo + ' first'; }) });
      if (!it) return; if (it === BACK) { st.step = 1; continue; }
      if (it.settings) { dev._openSettings && dev._openSettings(); return; }
      const item = it.ticket ? await ticketItem(it.ticket, shows) : null;
      if (it.ticket && !item) continue;
      let repo = it.repo || (it.ticket && ns.repoFor(repos, it.ticket.repo)) || null;
      if (it.add || it.local || (it.ticket && !repo)) {
        const slug = await addRepoInline(T, repos, { src: it.ticket && ns.parseRepoSource(it.ticket.repo), local: it.local });
        if (!slug) return; if (slug === BACK) continue;
        reposP = wtdJson(['repo', 'ls']);
        repo = (await reposP.catch(() => [])).find((r) => r.slug === slug);
        if (!repo) { vscode.window.showErrorMessage('Added ' + slug + ', but it isn’t listed by `wtd repo ls`.'); continue; }
      }
      st.plan = !!it.plan; st.repo = repo; st.item = item; st.pasted = !!item; st.platform = null; st.peer = null;
      if (item) st.branch = null;
      if (!st.plan) {
        const p = await pickPlatform(st.repo, platformsP, platformCfgP);
        if (!p) return; if (p === BACK) continue;
        st.platform = p.id; st.peer = null;
        if (p.kind === 'peer') {
          const there = await onPeer(p, st);
          if (!there) return; if (there === BACK) continue;
          if (there.direct) st.platform = there.direct;
          else { st.peer = p.peer; st.account = there.account; }
        }
      }
      st.step = st.plan || st.item ? 4 : 3; continue;
    }
    if (st.step === 3) {
      const slug = st.repo.slug;
      const base = [
        { iconPath: pickIcon('people', 'purple'), label: 'Delegator', description: 'long-lived home for ' + slug + ' docs and research; its agent starts worktrees for you', delegate: true },
        { iconPath: pickIcon('plus', 'green'), label: 'Blank session', description: 'start from ' + (st.repo.base || st.repo.default_branch || 'the default branch'), blank: true },
        { iconPath: pickIcon('branch', 'blue'), label: 'Existing branch…', description: 'check out a branch that already exists', existing: true },
      ];
      const noSource = !(st.repo.github && st.repo.github.issueSource) && !st.repo.github_detected;
      const loaded = noSource ? Promise.resolve([...base, { label: '', kind: vscode.QuickPickItemKind.Separator },
        { iconPath: pickIcon('link', 'blue'), label: 'Link this repo to GitHub issues…', description: 'Settings', settings: true }])
        : wtdJson(['issues', 'ls', slug]).then((r) => {
        const src = r.source || {};
        const where = src.kind === 'project' ? 'Project #' + src.number + (src.offer && src.offer.length ? ' · ' + src.offer.join(', ') : '') : 'Issues · ' + (src.repo || '');
        const items = dev.boards.pickable(r.items || [], dev._daemonRows().rows);
        const colors = pi.areaColors(items.map((i) => i.title));
        const row = (i, status) => ({
          iconPath: pickIcon(i.kind === 'draft' ? 'note' : i.mine ? 'mine' : 'issue', colors.get(pi.area(i.title)) || 'gray'),
          label: (i.number ? '#' + i.number + ' ' : '') + i.title,
          description: [status ? '' : i.status, ...(i.labels || []).map(pi.label), i.mine || !(i.assignees || []).length ? '' : '→ ' + i.assignees.join(', ')].filter(Boolean).join(' · '),
          item: i,
        });
        const list = ns.byStatus(items, r.columns, where).flatMap((s) => [{ label: s.name + ' (' + s.items.length + ')', kind: vscode.QuickPickItemKind.Separator }, ...s.items.map((i) => row(i, s.status))]);
        return [...base, ...(list.length ? list : [{ label: where + ' (0)', kind: vscode.QuickPickItemKind.Separator }])];
      }, (e) => [...base, { label: '', kind: vscode.QuickPickItemKind.Separator }, { label: '$(warning) Couldn’t load issues', detail: e.message, settings: true }]);
      const it = await wizardPick({ title: T, step: 3, total: 4, placeholder: 'What will this session work on? (type to search issues, or paste a link)', items: loaded,
        pinned: (v) => ticketPick(v, shows, (t) => (ns.repoFor([st.repo], t.repo) ? slug : 'in ' + slug)) });
      if (!it) return; if (it === BACK) { st.step = 2; continue; }
      if (it.settings) { dev._openSettings && dev._openSettings(); return; }
      if (it.ticket) {
        const item = await ticketItem(it.ticket, shows);
        if (!item) continue;
        st.item = item; st.delegate = false; st.existing = false; st.branch = null; st.step = 4; continue;
      }
      st.delegate = !!it.delegate;
      if (st.delegate) { st.item = null; st.branch = slug; st.existing = false; st.step = 5; continue; }
      if (it.existing) {
        const br = await pickBranch(dev, slug); if (br === BACK) continue; if (!br) return;
        st.item = null; st.branch = br; st.existing = true; st.step = 5; continue;
      }
      st.item = it.item || null; st.existing = false; st.branch = null; st.step = 4; continue;
    }
    if (st.step === 4) {
      const proposed = st.plan ? 'new-app' : st.item ? branchFor(st.item) : 'feat/';
      const v = await wizardInput({ title: T, step: 4, total: 4, value: st.branch || proposed,
        prompt: st.plan ? 'Name for the planning agent' : 'Branch name (also the worktree name)',
        selection: st.item || st.plan ? undefined : [proposed.length, proposed.length],
        validate: (x) => {
          const bad = validBranch(x); if (bad) return bad;
          const id = (st.plan ? 'plan' : st.repo.slug + (st.peer ? '@' + st.peer : '')) + '/' + x.trim();
          if (dev.daemon && dev.daemon.wts.has(id)) return { message: 'A worktree with this name exists — Enter opens it', severity: vscode.InputBoxValidationSeverity.Warning };
          return null;
        } });
      if (!v) return; if (v === BACK) { st.step = st.plan || st.pasted ? 2 : 3; continue; }
      st.branch = v; st.step = 5; continue;
    }
    if (st.step === 5) {
      const groups = (dev.daemon && dev.daemon.running && dev.daemon.groups) || [];
      if (groups.length) {
        const items = [{ label: 'Ungrouped', iconPath: pickIcon('folder', 'gray'), g: null }, ...groups.map((g) => ({ label: g.name, iconPath: pickIcon('folder', pi.hue(g.name)), g: g.id }))];
        const it = await wizardPick({ title: T, step: 5, total: 5, placeholder: 'Add it to a group?', items });
        if (!it) return; if (it === BACK) { st.step = st.existing || st.delegate ? 3 : 4; continue; }
        st.group = it.g;
      }
      return launchSession(dev, st);
    }
  }
}

// Windows or a WSL distro, preselected by: repo default → global default → windows. Skipped (→ the
// resolved default) when Windows is the only platform. A Quick Pick can't disable items, so unavailable
// distros are marked ⊘ with their hints and refused on pick.
async function pickPlatform(repo, platformsP, cfgP) {
  let [list, cfg] = await Promise.all([platformsP, cfgP]);
  if (repo && repo.wsl) {   // the clone is inside a distro: its worktrees run there (or on the other side's own clone)
    list = (list || []).filter((p) => p.kind === 'peer' || (p.kind === 'wsl' && p.distro === repo.wsl));
    if (!list.some((p) => p.kind === 'peer')) return { id: 'wsl:' + repo.wsl };
  }
  list = peers.onePerDistro(list || []);
  const want = (repo && repo.platform) || (cfg && cfg.default_platform) || (IS_WIN ? 'windows' : 'linux');
  if (list.length === 1 && list[0].kind === 'peer' && list[0].ok) return list[0];
  if (list.length < 2) return { id: null };   // `agent` resolves the default itself
  const wanted = (p) => p.id === want || !!(p.direct && p.direct.id === want);
  const distro = (p) => (p.direct ? p.direct.distro : '');
  const source = repo && repo.wsl ? 'where ' + repo.slug + ' is cloned' : repo && repo.platform ? 'default for ' + repo.slug : cfg && cfg.default_platform && cfg.default_platform !== 'windows' ? 'global default' : '';
  for (;;) {
    const items = list.map((p) => ({
      iconPath: p.kind === 'peer' && !distro(p) ? pickIcon('remote', p.ok ? 'purple' : 'gray') : p.kind === 'windows' ? pickIcon('windows', p.ok ? 'blue' : 'gray') : pickIcon('terminal', p.ok ? 'orange' : 'gray'),
      label: (p.kind === 'peer' ? distro(p) || p.peer : p.kind === 'wsl' ? p.distro : p.kind === 'linux' ? 'Linux' : 'Windows') + (p.ok ? '' : ' $(circle-slash)'),
      description: [wanted(p) && source ? source : '', distro(p) ? 'on ' + p.peer : p.kind === 'peer' ? 'the other WorkTreeDev' : '', p.default_user ? 'as ' + p.default_user : '',
        ['git', 'claude', 'codex'].filter((t) => p.kind !== 'peer' && p.tools && p.tools[t]).join(' · ')].filter(Boolean).join(' · '),
      detail: p.ok ? undefined : (p.hints || []).join(' · ') || 'not available',
      p,
    }));
    const it = await wizardPick({ title: 'New Session', step: 2, total: 4, placeholder: 'Run it on which platform?', items, active: (i) => wanted(i.p) });
    if (!it || it === BACK) return it;
    if (it.p.ok) return it.p;
    if (it.p.kind === 'peer') wtdRun(['peer', 'retry', it.p.peer]);
    vscode.window.showWarningMessage((it.p.peer || it.p.id) + ' isn’t ready: ' + ((it.p.hints || [])[0] || 'not available'));
  }
}

// A session on a peer uses the repos and logins over there. → { account } | { direct: platform id } | BACK | undefined
async function onPeer(p, st) {
  const peer = p.peer;
  const ask = (...a) => wtdJson(['peer', 'run', peer, '--'].concat(a));
  let repos, accts;
  try { [repos, accts] = await Promise.all([ask('repo', 'ls', '--json'), ask('account', 'ls', '--json')]); }
  catch (e) { vscode.window.showWarningMessage(e.message); return BACK; }
  if (!repos.some((r) => r.slug === st.repo.slug)) {
    if (p.direct && p.direct.ok) return { direct: p.direct.id };
    vscode.window.showWarningMessage(st.repo.slug + ' isn’t set up on ' + peer + ' yet. Add it there (Settings → Repositories), then try again.');
    return BACK;
  }
  const usable = accts.filter((a) => a.logged_in);
  const same = usable.find((a) => a.provider === st.account.provider && a.name === st.account.name);
  if (same || usable.length < 2) return { account: same || usable[0] || null };
  const it = await wizardPick({ title: 'New Session', step: 2, total: 4, placeholder: st.account.name + ' isn’t logged in on ' + peer + '. Which account there?',
    items: usable.map((a) => ({ iconPath: a.provider === 'claude' ? pickIcon('sparkle', 'claude') : pickIcon('hex', 'teal'), label: a.name, description: [a.email, a.plan].filter(Boolean).join(' · '), a })) });
  return !it || it === BACK ? it : { account: it.a };
}

// branches on origin, newest first (for "Existing branch…")
async function pickBranch(dev, slug) {
  const repo = (await wtdJson(['repo', 'ls'])).find((r) => r.slug === slug);
  const bare = repo ? repo.path : path.join(DEV, 'repos', slug, '.bare');
  const git = wsl.gitCommand(bare, ['-c', 'safe.bareRepository=all', 'for-each-ref', '--sort=-committerdate',
    '--format=%(refname:short)\t%(committerdate:relative)\t%(subject)', 'refs/remotes/origin', 'refs/heads']);
  const branches = new Promise((resolve, reject) => cp.execFile(git.cmd, git.args, { windowsHide: true, maxBuffer: 8 * 1024 * 1024 }, (e, so) => {
    if (e) return reject(e);
    const seen = new Set();
    resolve((so || '').split('\n').filter(Boolean).map((l) => l.split('\t')).map(([ref, when, subj]) => ({ name: ref.replace(/^origin\//, ''), when, subj }))
      .filter((b) => b.name !== 'HEAD' && b.name !== 'origin' && !seen.has(b.name) && seen.add(b.name))
      .map((b) => ({ iconPath: pickIcon('branch', /^(main|master|qa|dev|develop)$/.test(b.name) ? 'green' : pi.hue(b.name.split('/')[0])), label: b.name, description: b.when, detail: b.subj, branch: b.name })));
  }));
  const it = await wizardPick({ title: 'New Session', step: 3, total: 4, placeholder: 'Which branch?', items: branches });
  if (!it) return undefined; if (it === BACK) return BACK;
  return it.branch;
}

// archived worktrees here and on connected peers
async function archivedEverywhere(dev) {
  const up = (dev.daemon.peers || []).filter((p) => p.state === 'connected').map((p) => p.name);
  const all = await Promise.all([wtdJson(['archive', '--list'])].concat(up.map((n) =>
    wtdJson(['peer', 'run', n, '--', 'archive', '--list']).then((l) => l.map((a) => ({ slug: a.slug + '@' + n, name: a.name })), () => []))));
  return all.flat();
}

async function launchSession(dev, st) {
  const at = st.peer ? '@' + st.peer : '';   // on a peer: `wtd agent app@windows …` runs it there
  const slug = (st.plan ? 'plan' : st.delegate ? 'delegate' : st.repo.slug) + at, name = st.branch;
  const id = slug + '/' + name;
  if (dev.daemon && dev.daemon.wts.has(id)) { dev.openOrFocus(slug, name); return; }
  const args = [];
  if (st.account) args.push('--account', st.account.provider === 'codex' ? 'codex:' + st.account.name : st.account.name);
  if (st.platform && !st.peer) args.push('--platform', st.platform);
  const onWsl = !!st.peer || (!!st.platform && st.platform.startsWith('wsl:'));
  if (st.item) {
    let detail = null;
    if (st.item.number && st.item.repo) detail = await wtdJson(['issues', 'show', st.item.repo, String(st.item.number)]).catch(() => null);
    const file = path.join(WTD, 'state', 'issues', id.replace(/\//g, '__') + '.md');
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, issueMarkdown(st.item, detail));
    args.push('--issue-file', file.replace(/\\/g, '/'));
    if (st.item.number && st.item.repo) args.push('--ticket', st.item.repo + '#' + st.item.number);
    if (st.item.item_id) args.push('--project-item', st.item.item_id);
  }
  const t = vscode.window.createTerminal({ name: peers.tabName(slug, name), location: { viewColumn: vscode.ViewColumn.One }, env: wtdTermEnv(), shellPath: wtdExe(),
    shellArgs: ['agent', slug, name].concat(args) });
  dev._terms.set(dev._key(slug, name), t); dev._current = t;
  t.show();
  dev._focusSession(t);
  // after the worktree exists: dock its shell + Changes panel (both skip a missing folder, so the focus
  // above was too early for them), join the chosen group, move the project card
  const afterCreate = async () => {
    const wt = dev._wtPath(slug, name);
    for (let i = 0; i < 60 && !(dev.daemon && dev.daemon.wts.has(id) && (onWsl || fs.existsSync(path.join(wt, '.git')))); i++) await new Promise((r) => setTimeout(r, 1000));
    if (t.exitStatus === undefined && dev._current === t) dev._focusSession(t, dev.onTermActive(t));
    if (st.group && dev.daemon && dev.daemon.running) dev.daemon.request('group.assign', { worktree: id, group: st.group }).catch(() => {});
    if (st.item && st.item.item_id) {
      wtdJson(['issues', 'start', st.repo.slug, st.item.item_id]).then((r) => { if (r && r.moved) vscode.window.setStatusBarMessage('$(project) Moved the card to ' + r.to, 5000); },
        (e) => vscode.window.showWarningMessage('Couldn’t move the project card: ' + e.message));
    }
  };
  afterCreate();
  setTimeout(() => dev._postRoster(), 2500);
}

function activate(context) {
  // resolve the real dev base (the tree is relocatable) before anything scans it
  const mine = refreshDevRoot();
  if (INSTANCE) vscode.commands.executeCommand('setContext', 'claudeStatus.active', mine);
  if (!mine) return;
  initTerminalNames(context);

  const provider = new ClaudeStatusProvider();
  context.subscriptions.push(vscode.window.registerFileDecorationProvider(provider));

  const dev = new DevSummaryProvider();
  dev._extUri = context.extensionUri;
  dev._extVersion = context.extension && context.extension.packageJSON && context.extension.packageJSON.version;
  dev._state = context.globalState;
  dev.boards = new Boards({ home: HOME, exec: (...a) => cp.execFile(...a), changed: () => dev._postRoster(),
    config: () => { try { return JSON.parse(fs.readFileSync(path.join(WTD, 'config.json'), 'utf8')); } catch { return {}; } } });

  // v2 daemon: one pipe subscription replaces the panel's scanning, polling and process spawning.
  // Pushes are coalesced per kind so a burst of agent activity costs one repaint.
  const pending = new Set(); let flush = null;
  const kick = (kind) => {
    pending.add(kind);
    if (flush) return;
    flush = setTimeout(() => {
      flush = null;
      const kinds = new Set(pending); pending.clear();
      if (kinds.has('daemon')) { dev._postDaemon(); dev._postMonitor(); }
      if (kinds.has('fleet') || kinds.has('daemon')) dev._postRoster();
      if (kinds.has('accounts') || kinds.has('peers')) dev._postLimits();
      if (kinds.has('metrics')) dev._postMonitor();
      if (kinds.has('update')) dev._postUpdate();
    }, 150);
  };
  let settings = null;
  dev.daemon = new DaemonClient((kind, wt, prev) => {
    // folder colours: refresh just the worktree whose status changed
    if (kind === 'fleet' && wt && (!prev || prev.status !== wt.status) && wt.path) provider.refresh(vscode.Uri.file(wt.path));
    if (kind === 'fleet' && wt && dev.gitView) dev.gitView.onWorktree(wt, prev);
    if (kind === 'fleet' && wt && dev.changes) dev.changes.onWorktree(wt, prev);
    // after a reload the restored session terminal is active before the fleet is known, so nothing
    // could match it to a worktree then; dock its shell + Changes once the first snapshot lands
    if (kind === 'fleet' && !wt && !dev._dockedOnce && vscode.window.activeTerminal) { dev._dockedOnce = true; dev.onTermActive(vscode.window.activeTerminal); }
    if (settings && (kind === 'daemon' || kind === 'accounts' || kind === 'peers')) settings.onDaemonChange();
    if (kind === 'release' && wt) { dev.releaseWorktree(wt).catch(() => {}); return; }
    if (kind === 'started' && wt) { dev.onStarted(wt); return; }
    if (kind === 'messages') { dev._onMessages(); kick('fleet'); }
    if (kind === 'update') { dev._onUpdate(); if (settings) settings.onDaemonChange(); }
    kick(kind);
  });
  const reg0 = (id, fn) => context.subscriptions.push(vscode.commands.registerCommand(id, fn));
  settings = new SettingsPanel({
    vscode, wtdExe, daemonInstalled, daemon: dev.daemon, log: _dbg,
    media: vscode.Uri.joinPath(context.extensionUri, 'media'),
    toggleDaemon: (want) => dev.toggleDaemon(want),
    restartToUpdate: () => dev.restartToUpdate(),
    restartAll: () => dev.restartAll(),
  });
  dev._openSettings = () => settings.open();
  dev.costs = new Costs({
    json: wtdJson, changed: () => dev._postCosts(),
    peers: () => [...new Set([...dev.daemon.wts.values()].filter((w) => w.peer && !w.unreachable).map((w) => w.peer))],
  });
  context.subscriptions.push({ dispose: () => clearInterval(dev._costTimer) });
  dev.resources = new ResourcesPanel({
    costs: () => dev.costs,
    vscode, media: vscode.Uri.joinPath(context.extensionUri, 'media'),
    daemon: () => dev.daemon, onVisibility: () => dev._syncMetrics(),
  });
  context.subscriptions.push({ dispose: () => dev.resources.dispose() });
  reg0('claudeStatus.openResources', () => dev.resources.open());
  context.subscriptions.push({ dispose: () => settings.dispose() });
  if (daemonInstalled()) dev.daemon.start();
  context.subscriptions.push({ dispose: () => dev.daemon.dispose() });
  const reg = (id, fn) => context.subscriptions.push(vscode.commands.registerCommand(id, fn));
  reg('claudeStatus.startDaemon', () => dev.toggleDaemon(true));
  reg('claudeStatus.stopDaemon', () => dev.toggleDaemon(false));
  reg('claudeStatus.toggleDaemon', () => dev.toggleDaemon());
  reg('claudeStatus.restartAll', () => dev.restartAll());
  reg('claudeStatus.newSession', () => dev.newAgent());
  reg('claudeStatus.openSettings', () => dev._openSettings());
  reg('claudeStatus.openAssistant', () => dev.openOrFocusAssistant());
  reg('claudeStatus.docsOpen', () => docsOpen());
  reg('claudeStatus.docsNew', () => docsNew());
  reg('claudeStatus.openTerminal', () => dev.openOrFocusTerminal());
  reg('claudeStatus.reviewMessages', () => dev.reviewMessages());
  reg('claudeStatus.showApprovals', () => dev.showApprovals());
  // its own id: without one it shares the extension's single show/hide entry in the status bar's menu
  dev.msgBar = vscode.window.createStatusBarItem('claudeStatus.messages', vscode.StatusBarAlignment.Left, 1000);
  dev.msgBar.name = 'WorkTreeDev: agent messages awaiting approval';
  dev.msgBar.command = 'claudeStatus.showApprovals';
  dev.msgBar.backgroundColor = new vscode.ThemeColor('statusBarItem.warningBackground');
  context.subscriptions.push(dev.msgBar);
  dev._msgCue();
  context.subscriptions.push(vscode.window.registerWebviewViewProvider('claudeStatus.limit', dev));
  wslfs.register(context);
  dev.gitView = new GitView(context, dev, TESTS_FLAG);
  dev.changes = new ChangesPanel(context, dev, TESTS_FLAG);
  // terminal SHA links select the commit in the docked panel (the tree's multi-diff when it's off)
  dev.gitView.onShowCommit = (t, sha) => (t && dev.changes.enabled() ? dev.changes.showCommit(t.slug, t.name, sha) : dev.gitView.showCommit(t, sha));
  reg('claudeStatus.showChanges', () => {
    const k = dev._focusedWorktreeKey();
    if (k) { const j = k.indexOf('\x01'); dev.changes.follow(k.slice(0, j), k.slice(j + 1)); } else dev.changes.pick();
  });
  { const k = dev._terminalKey(vscode.window.activeTerminal);
    if (k) { const j = k.indexOf('\x01'); dev.gitView.follow(k.slice(0, j), k.slice(j + 1)); dev.changes.follow(k.slice(0, j), k.slice(j + 1)); } }
  // the tray: `wtd open <id> --in vscode` and New session ▸ VS Code. The links are for a window that hasn't taken the request
  context.subscriptions.push(vscode.window.registerUriHandler({ handleUri(uri) {
    const q = new URLSearchParams(uri.query), slug = q.get('slug'), name = q.get('name');
    if (uri.path === '/open' && slug && name) dev.openOrFocus(slug, name);
    else if (uri.path === '/new') dev.newAgent();
  } }));
  context.subscriptions.push({ dispose: openreq.watch(path.join(WTD, 'state', 'open'),
    () => openreq.hasFolder((vscode.workspace.workspaceFolders || []).map((f) => f.uri.fsPath), DEV),
    (r) => { if (r.new) dev.newAgent(); else if (r.slug && r.name) dev.openOrFocus(r.slug, r.name); }) });
  // ctrl+v in a focused session → image-aware paste (see DevSummaryProvider.smartPaste)
  context.subscriptions.push(vscode.commands.registerCommand('claudeStatus.smartPaste', (args) => dev.smartPaste(args)));
  context.subscriptions.push(vscode.commands.registerCommand('claudeStatus.reopenArchived', async () => {
    const it = await vscode.window.showQuickPick(archivedEverywhere(dev).then((l) => l.map((a) => ({ label: a.name, description: a.slug, a }))),
      { title: 'Reopen an archived worktree', placeHolder: 'Its branch, notes and conversation come back', matchOnDescription: true });
    if (it) dev.openOrFocus(it.a.slug, it.a.name);
  }));
  // a terminal swallows ctrl+v (sends it to the shell) unless the bound command is in commandsToSkipShell
  if (IS_WIN) {
    const tcfg = vscode.workspace.getConfiguration('terminal.integrated');
    const skip = tcfg.inspect('commandsToSkipShell');
    const cur = (skip && skip.globalValue) || [];
    if (!cur.includes('claudeStatus.smartPaste'))
      tcfg.update('commandsToSkipShell', cur.concat('claudeStatus.smartPaste'), vscode.ConfigurationTarget.Global).then(undefined, () => {});
  }
  // the chat / shell / Changes split needs visible dividers: paint them in the window's Peacock colour
  // (beside Peacock's own workspace colorCustomizations), else a neutral grey in user settings
  const syncDividers = () => {
    const wcfg = vscode.workspace.getConfiguration('workbench');
    const ins = wcfg.inspect('colorCustomizations') || {};
    const peacock = vscode.workspace.getConfiguration('peacock').get('color');
    const set = (scope, cur, val) => {
      if ((cur || {})['editorGroup.border'] === val) return;
      const next = Object.assign({}, cur);
      if (val) next['editorGroup.border'] = val; else delete next['editorGroup.border'];
      wcfg.update('colorCustomizations', next, scope).then(undefined, () => {});
    };
    if (peacock && vscode.workspace.workspaceFolders) set(vscode.ConfigurationTarget.Workspace, ins.workspaceValue, peacock);
    else if (!INSTANCE && !(ins.globalValue || {})['editorGroup.border']) set(vscode.ConfigurationTarget.Global, ins.globalValue, '#6e7681');
  };
  syncDividers();
  context.subscriptions.push(vscode.workspace.onDidChangeConfiguration((e) => { if (e.affectsConfiguration('peacock.color')) syncDividers(); }));
  context.subscriptions.push(vscode.workspace.onDidChangeConfiguration((e) => {
    if (!e.affectsConfiguration('claudeStatus')) return;
    settings.reloadEditor();
    if (!e.affectsConfiguration('claudeStatus.sharedShell') && !e.affectsConfiguration('claudeStatus.sessionShell')) return;
    dev._shownShell = null; dev._offered = false;
    if (dev._current) dev.onTermActive(dev._current);   // the selected session gets the other kind now
  }));

  // agents propose preset changes (MCP preset_propose → .wtd/state/preset-proposals/<id>.json); each
  // pending one asks the user once, with a diff, before anything is written
  const asked = new Set();
  const askProposals = () => wtdJson(['custom', 'proposals']).then((rows) => {
    for (const r of rows || []) {
      const p = r.proposal;
      if (p.state !== 'pending' || asked.has(p.id)) continue;
      asked.add(p.id);
      const scope = (p.repo || 'every repo') + (p.platform ? ' on ' + p.platform : '');
      const what = (p.content == null ? 'delete ' : '') + p.path + ' (' + scope + ')';
      const prompt = () => vscode.window.showInformationMessage((p.from ? p.from + ' proposes' : 'An agent proposes') + ' a preset change: ' + what
        + (p.reason ? ' — ' + p.reason : ''), 'Review', 'Accept', 'Reject').then((c) => {
        if (c === 'Review') {
          const cur = fs.existsSync(r.target) ? vscode.Uri.file(r.target) : vscode.Uri.parse('untitled:' + p.path);
          vscode.commands.executeCommand('vscode.diff', cur, vscode.Uri.file(r.proposed), 'Preset proposal: ' + what);
          return prompt();   // ask again with the diff open
        }
        if (c === 'Accept') return wtdJson(['custom', 'accept', p.id]).then(() => vscode.window.setStatusBarMessage('$(check) Preset saved — new sessions get it', 5000),
          (e) => vscode.window.showErrorMessage('Preset proposal: ' + e.message));
        if (c === 'Reject') return wtdJson(['custom', 'reject', p.id]).catch(() => {});
        asked.delete(p.id);   // dismissed: ask again on the next change
      });
      prompt();
    }
  }).catch(() => {});
  const ppWatcher = vscode.workspace.createFileSystemWatcher(new vscode.RelativePattern(path.join(WTD, 'state', 'preset-proposals'), '*.json'));
  ppWatcher.onDidCreate(askProposals); ppWatcher.onDidChange(askProposals);
  context.subscriptions.push(ppWatcher);
  askProposals();

  // HTML mockups staged by the `preview` command (→ .wtd/state/previews/<slug>/<name>/<label>.html): watch
  // that tree so a 🖼 appears on the worktree's row. Markdown previews are found as the roster is built.
  const pvDir = path.join(WTD, 'state', 'previews');
  const pvWatcher = vscode.workspace.createFileSystemWatcher(new vscode.RelativePattern(pvDir, '**/*.html'));
  const pvChange = (uri) => {
    const k = dev._previewKey(uri.fsPath); if (!k) return;
    dev._scanPreviews(k.slug, k.name); dev._postRoster();   // refresh the worktree's tab set
    if (dev.changes) dev.changes._pollPreviews();   // the Changes panel's preview tabs (its poll is the backstop)
  };
  pvWatcher.onDidCreate(pvChange); pvWatcher.onDidChange(pvChange); pvWatcher.onDidDelete(pvChange);
  context.subscriptions.push(pvWatcher);
  // seed from any previews already on disk (so they survive a window reload)
  try { for (const slug of fs.readdirSync(pvDir, { withFileTypes: true }).filter((d) => d.isDirectory())) {
    const walk = (d) => { for (const e of fs.readdirSync(d, { withFileTypes: true })) {
      const fp = path.join(d, e.name);
      if (e.isDirectory()) walk(fp);
      else if (e.name.endsWith('.html')) { const k = dev._previewKey(fp); if (k) dev._scanPreviews(k.slug, k.name); }
    } };
    walk(path.join(pvDir, slug.name));
  } } catch {}
  // the dev base is derived from the open folders — re-resolve it (and repaint) if they change
  context.subscriptions.push(vscode.workspace.onDidChangeWorkspaceFolders(() => { refreshDevRoot(); dev._postRoster(); }));
  // keep the roster's terminal map + unread flags in sync with the actual terminals
  context.subscriptions.push(termlog.watch(vscode, (t, command) => (dev._shared().ours(t, command) ? null : dev._shellLog(t))));
  context.subscriptions.push(vscode.window.onDidCloseTerminal((t) => dev.onTermClosed(t)));
  context.subscriptions.push(vscode.window.onDidChangeActiveTerminal((t) => dev.onTermActive(t)));
  // Status changes arrive through ONE central folder the status hook mirrors into: $WTD/state/status/<key>
  // (key = path under worktrees/ with '/' → '__'; '_dev' = the dev base / assistant). A single
  // non-recursive fs.watch replaces a workspace-wide '**/.claude-status' glob — no recursive watching of
  // every worktree, works with worktrees/** in files.watcherExclude, and holds no handle on any worktree
  // dir (which on Windows blocks `git worktree move/remove`).
  let rosBump = null, statusWatch = null, statusWatchDir = '';
  const onStatus = (key) => {
    const dir = key === '_dev' ? DEV : path.join(DEV, 'worktrees', ...key.split('__'));
    provider.refresh(vscode.Uri.file(dir));
    if (dev._gitCache) dev._gitCache.delete(dir);   // a turn started/ended: re-check just this worktree's git state
    // throttle, not debounce: with many agents firing, a resetting debounce can starve the roster
    if (!rosBump) rosBump = setTimeout(() => { rosBump = null; dev._postRoster(); }, 250);
  };
  const watchStatus = () => {
    const dir = path.join(WTD, 'state', 'status');
    if (statusWatch && statusWatchDir === dir) return;
    if (statusWatch) { try { statusWatch.close(); } catch {} statusWatch = null; }
    try { fs.mkdirSync(dir, { recursive: true }); } catch {}
    try {
      const w = fs.watch(dir, (ev, file) => { if (file) onStatus(String(file)); });
      w.on('error', () => { try { w.close(); } catch {} if (statusWatch === w) statusWatch = null; });
      statusWatch = w; statusWatchDir = dir;
    } catch (e) { _dbg('status watch failed: ' + ((e && e.stack) || e)); }
  };
  watchStatus();
  const statusRewatch = setInterval(watchStatus, 30000);   // re-arm after an error or a dev-root change
  context.subscriptions.push({ dispose: () => { clearInterval(statusRewatch); if (statusWatch) try { statusWatch.close(); } catch {} } });

}

function deactivate() {}

module.exports = { activate, deactivate };
