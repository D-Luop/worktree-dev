// The Changes panel — a webview view in VS Code's right (secondary) sidebar. It follows the focused session and shows that worktree's branch commits plus
// uncommitted changes, with a live, VSCode-styled diff (inline or side-by-side, word-level highlights).
//
// Layout: the session's Claude chat has the editor area, its plain shell the bottom panel under it, and this
// view the full height to their right.
// Closing the panel only hides it until the next session is focused — it's meant to be always there
// (setting: claudeStatus.changesPanel). Live: one recursive fs.watch on the shown worktree (debounced) plus the
// daemon's git-state pushes for commits.
//
// Its bottom pane also has a Plan tab (.claude/plans/active-plan.md) and one tab per preview (previews.js):
// markdown is rendered into the page by markdown.js, HTML mockups go in a sandboxed iframe. An Approvals tab
// shows while agent messages to or from the worktree wait for the user's decision.

const vscode = require('vscode');
const fs = require('fs');
const path = require('path');
const gp = require('./gitparse.js');
const { revUri } = require('./gitview.js');
const bases = require('./base.js');
const generated = require('./generated.js');
const { fileUri } = require('./wslfs.js');
const { git, many, exec } = require('./gitrun.js');
const { makeCommentFinder } = require('./comments.js');
const { makeSyntax } = require('./syntax.js');
const wsl = require('./wslpath.js');
const wslFiles = require('./wslfiles.js');
const pvs = require('./previews.js');
const peers = require('./peers.js');
const { render } = require('./markdown.js');
const mddiff = require('./mddiff.js');
const { makeFileIcon } = require('./fileicons.js');

const WORKING = '~working';
const BRANCH = '~branch';          // everything the branch changes: what a PR would show
const MAX_COMMITS = 200;
const FALLBACK_COMMITS = 30;
const PREVIEW_POLL_MS = 1000;   // the plan and previews: VSCode's file watcher misses them on Windows and over \\wsl.localhost
const MAX_MD = 2 * 1024 * 1024;
const IGNORE = /(^|[\\/])(\.git|node_modules|target|dist|build|out|\.next|\.turbo|\.cache|__pycache__|\.venv)([\\/]|$)|\.claude-status|\.claude-ticket\.md|github-issue-spec\.md/i;

// The same for a diff, where a failure must not look like "no changes". → { out } or { error }
async function gitDiff(wt, args) {
  const big = 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER', once = () => exec(wt, args, { maxBuffer: 128 * 1024 * 1024, timeout: 60000, secondTry: 10000 });
  let r = await once();
  if (r.error && r.code !== big && wsl.fromUnc(wt)) r = await once();
  return !r.error ? { out: r.out.toString('utf8') } : { error: r.code === big ? 'the diff is too large to show' : r.killed ? 'git took too long to answer' : r.error };
}

// A staged preview as an iframe srcdoc. srcdoc inherits the panel's nonce-only script-src, so the preview's
// inline scripts get the nonce (external ones don't: no network). The bridge relays the scroll offset to the
// panel — the only channel out of the sandbox.
const BRIDGE = '(function(){var P=parent;'
  + 'var q;addEventListener("scroll",function(){clearTimeout(q);q=setTimeout(function(){P.postMessage({__wtpv:"scroll",y:scrollY},"*");},120);},{passive:true});'
  + 'addEventListener("message",function(e){var d=e.data;if(e.source===P&&d&&d.__wtpv==="scroll")scrollTo(0,d.y);});})();';
function previewDoc(raw, nonce) {
  const html = String(raw).replace(/<script\b(?![^>]*\b(?:nonce|src)\s*=)/gi, '<script nonce=' + nonce);
  const bridge = '<script nonce=' + nonce + '>' + BRIDGE + '</script>';
  return /<\/body>/i.test(html) ? html.replace(/<\/body>(?![\s\S]*<\/body>)/i, bridge + '</body>') : html + bridge;
}

const WIDENED = 'claudeStatus.changesWidened';

class ChangesPanel {
  constructor(context, dev, testsFlag) {
    this.context = context; this.dev = dev; this.testsFlag = testsFlag;
    this.panel = null; this.target = null; this.sel = null;
    this._watch = null; this._deb = null; this._gen = 0;
    this._pvIds = '';      // the preview ids last posted
    this._pvId = null;     // the document tab the webview shows, 'plan' or a preview id (kept fresh by the poll)
    this._pvSent = '';     // id + mtime + size of the document last posted
    this._pvText = null;   // its markdown: a ticked checkbox is only written over the line it was rendered from
    this._apAll = false;   // the Approvals tab shows every worktree's messages, not just the target's
    this._apAuto = [];     // recent family messages (auto, no approval) (message.list), refreshed on every message push
    context.subscriptions.push({ dispose: () => { this._unwatch(); this._stopPoll(); } });
    context.subscriptions.push(vscode.window.registerWebviewViewProvider('claudeStatus.changesView', this, { webviewOptions: { retainContextWhenHidden: true } }));
  }
  enabled() { return vscode.workspace.getConfiguration('claudeStatus').get('changesPanel', true); }
  // files and native diffs open in a column beside the chat
  _col() { return vscode.ViewColumn.Two; }

  // ---- docking ----
  // called by VS Code when the view is first shown (and again if its container was closed for good)
  resolveWebviewView(view) {
    const media = vscode.Uri.joinPath(this.context.extensionUri, 'media'), w = view.webview;
    w.options = { enableScripts: true, localResourceRoots: [media] };
    const nonce = this._nonce = Math.random().toString(36).slice(2) + Date.now().toString(36);
    const html = fs.readFileSync(path.join(this.context.extensionUri.fsPath, 'changes.html'), 'utf8');
    w.onDidReceiveMessage((m) => this._onMsg(m).catch((e) => vscode.window.showErrorMessage('Changes: ' + e.message)));
    w.html = html.split('__NONCE__').join(nonce).split('__CSP__').join(w.cspSource)
      .replace('__FILE_ICON__', () => '(' + makeFileIcon + ')()')
      .replace('__SYNTAX__', () => '(' + makeSyntax + ')()')
      .replace('__COMMENTS__', () => '(' + makeCommentFinder + ')()')
      .replace('__CODICON_HREF__', w.asWebviewUri(vscode.Uri.joinPath(media, 'codicon.css')).toString());
    view.onDidDispose(() => { if (this.panel === view) { this.panel = null; this._stopPoll(); } });
    view.onDidChangeVisibility(() => { if (view.visible && this._stale) this.refresh(); });
    this.panel = view;
    this._stopPoll();
    let tick = 0;   // every third time for a WSL worktree: each read crosses into the distro
    this._pvTimer = setInterval(() => { if (tick++ % 3 === 0 || !this.target || !wsl.fromUnc(this.target.wt)) this._pollPreviews().catch(() => {}); }, PREVIEW_POLL_MS);
    if (this.target) this.refresh(true);
  }
  // make sure the view is showing in the right sidebar, leaving the focus in the session
  // → true when it was just created
  async ensure() {
    if (!this.enabled()) return false;
    await this.dev.ensureLayout();
    if (this.panel) { if (!this.panel.visible) this.panel.show(true); return false; }
    if (this._opening) { await this._opening; return false; }
    this._opening = this._firstShow();
    try { await this._opening; } finally { this._opening = null; }
    return !!this.panel;
  }
  // a view can't be opened without focusing it, so hand the focus back
  async _firstShow() {
    const sized = new Promise((res) => { this._onSize = res; setTimeout(res, 3000); });
    await vscode.commands.executeCommand('claudeStatus.changesView.focus').then(undefined, () => {});
    const size = await sized; this._onSize = null;
    // VS Code opens a new sidebar 300px wide and has no way to ask for more: widen it once, then it's yours
    if (size && !this.context.globalState.get(WIDENED)) {
      const steps = Math.min(20, Math.ceil((size.screen * 0.38 - size.width) / 60));
      for (let i = 0; i < steps; i++) await vscode.commands.executeCommand('workbench.action.increaseViewSize');
      this.context.globalState.update(WIDENED, true);
    }
    const t = this.dev._current;
    if (t && t.exitStatus === undefined) t.show();
  }

  // ---- targeting ----
  async follow(slug, name) {
    if (!this.enabled()) return;
    const same = this.target && this.target.slug === slug && this.target.name === name;
    const created = await this.ensure();
    if (same && !created) return;
    const wt = this.dev._wtPath(slug, name);
    const why = peers.noFiles(this.dev._row(slug, name));
    if (why) { this.target = null; this._unwatch(); this._post({ type: 'clear', text: why }); return; }   // not the last one's changes
    if (!wsl.there(path.join(wt, '.git'))) {
      this.target = null; this._unwatch();
      this._post({ type: 'clear', text: 'Its folder can’t be found: ' + wt });
      return;
    }
    this.target = { slug, name, wt, docs: wsl.blocked(wt) ? {} : null }; this.sel = null; this._shown = null;   // docs: read through wsl.exe
    this._apAll = false; this._apAuto = [];
    this._pvIds = ''; this._pvId = null; this._pvSent = ''; this._pvText = null;
    this._watchTarget();
    this._postLoading();
    this.refresh(true);
  }
  // reading a worktree can take a while: say which one
  _postLoading() { const t = this.target; if (t && this._listedFor !== t) this._post({ type: 'loading', target: { slug: t.slug, name: t.name } }); }
  // a worktree vanished (archived / removed) — drop it if it's the one shown
  forget(slug, name) {
    if (!this.target || this.target.slug !== slug || this.target.name !== name) return;
    this.target = null; this._unwatch();
    this._post({ type: 'clear' });
  }
  // the daemon pushed an update for a worktree; reload if it's ours and its git state moved
  onWorktree(w, prev) {
    if (!this.target || !w || w.slug !== this.target.slug || w.name !== this.target.name) return;
    if (prev && JSON.stringify(prev.git) === JSON.stringify(w.git)) return;
    this.refresh();
  }
  // bring the panel forward on a worktree's first preview, or its plan (the roster 🖼, ⋯ → Open plan / previews)
  async showPreview(slug, name) {
    if (!this.enabled()) {
      vscode.window.showInformationMessage('The plan and previews open in the Changes panel, which is turned off (setting: claudeStatus.changesPanel).');
      return;
    }
    const [first] = this.dev._scanPreviews(slug, name);
    await this.follow(slug, name);
    if (!this.panel) return;
    this.panel.show(true);
    this._post({ type: 'tab', target: { slug, name }, tab: first ? first.id : 'plan' });
  }
  // ---- agent messages awaiting approval ----
  // the Approvals tab: messages the target sent or will receive (or every worktree's, with `all`)
  async showApprovals(slug, name, all) {
    await this.follow(slug, name);
    if (!this.panel || !this.target) return;
    this._apAll = !!all;
    this.panel.show(true);
    this._postApprovals();
    this._post({ type: 'tab', target: { slug, name }, tab: 'approvals' });
  }
  onMessages() { this._postApprovals(); }
  _postApprovals() {
    const t = this.target; if (!t || !this.panel) return;
    const d = this.dev.daemon, id = t.slug + '/' + t.name, all = this._apAll;
    const mine = (m) => all || m.from === id || m.to === id;
    const view = (m) => ({ id: m.id, from: m.from, to: m.to, body: m.body, created: m.created, state: m.state, gone: !d.wts.has(m.to) });
    const open = (d.messages || []).filter(mine);
    const pending = open.filter((m) => m.state === 'pending').map(view);
    const autoIds = new Set(open.filter((m) => m.auto).map((m) => m.id));
    const auto = open.filter((m) => m.auto).map(view).concat(this._apAuto.filter((m) => mine(m) && !autoIds.has(m.id)));
    this._post({ type: 'approvals', target: { slug: t.slug, name: t.name }, all, pending, auto });
    // delivered family messages have left the pushed list: ask for the last day's
    const gen = this._apGen = (this._apGen || 0) + 1;
    d.request('message.list', all ? {} : { worktree: id }).then((list) => {
      if (gen !== this._apGen || t !== this.target) return;
      const since = Date.now() / 1000 - 86400;
      const recent = (list || []).filter((m) => m.auto && m.created >= since).map(view);
      if (JSON.stringify(recent) === JSON.stringify(this._apAuto)) return;
      this._apAuto = recent;
      this._postApprovals();
    }, () => {});
  }

  // select a specific commit (a SHA clicked in a session terminal)
  async showCommit(slug, name, sha) {
    const wt = this.dev._wtPath(slug, name);
    const full = ((await git(wt, ['rev-parse', '--verify', '--quiet', sha + '^{commit}'])) || '').trim();
    if (!full) { vscode.window.showInformationMessage(sha + ' is not a commit in ' + name + '.'); return; }
    await this.follow(slug, name);
    this.sel = full;
    this.refresh(true);
  }

  _watchTarget() {
    this._unwatch();
    const t = this.target; if (!t) return;
    if (wsl.fromUnc(t.wt) || wsl.windowsWorktree(t.wt)) return;   // no change notifications over UNC: the daemon's git pushes refresh it
    try {
      const w = fs.watch(t.wt, { recursive: true }, (ev, file) => {
        if (file && IGNORE.test(String(file))) return;
        this.refresh();
      });
      w.on('error', () => { try { w.close(); } catch {} if (this._watch === w) this._watch = null; });
      this._watch = w;
    } catch {}
  }
  _unwatch() { if (this._watch) { try { this._watch.close(); } catch {} this._watch = null; } }

  // ---- the plan and previews ----
  _previews() {
    const t = this.target; if (!t) return [];
    const dir = '.claude/previews/';
    return this.dev._scanPreviews(t.slug, t.name, t.docs && Object.keys(t.docs).filter((f) => f.startsWith(dir)).map((f) => f.slice(dir.length)));
  }
  // → an error to show, else null
  async _readDocs(t) {
    if (!t.docs) return null;
    try { t.docs = await wslFiles.docs(t.wt); t.docsError = null; } catch (e) { t.docsError = e.message; }
    return t.docsError;
  }
  // whether a document lives in the distro (a staged mockup doesn't)
  _inWsl(t, d) { return !!t.docs && !!t.docs[d.rel]; }
  async _readDoc(t, d) { return this._inWsl(t, d) ? wslFiles.read(t.wt, d.rel) : fs.readFileSync(d.file, 'utf8'); }
  // the document behind a tab: { kind, file, rel }
  _doc(id) {
    const t = this.target; if (!t || !id) return null;
    const d = id === 'plan' ? { kind: 'md', file: pvs.planFile(t.wt) } : this._previews().find((p) => p.id === id);
    if (!d) return null;
    const rel = path.relative(t.wt, d.file).replace(/\\/g, '/');
    return { kind: d.kind, file: d.file, rel: rel.startsWith('..') || path.isAbsolute(rel) ? path.basename(d.file) : rel };
  }
  _postPreviews(force) {
    const t = this.target; if (!t) return;
    const items = this._previews().map(({ id, label, kind }) => ({ id, label, kind }));
    const ids = JSON.stringify(items);
    if (!force && ids === this._pvIds) return;
    const changed = ids !== this._pvIds;
    this._pvIds = ids;
    this._post({ type: 'previews', target: { slug: t.slug, name: t.name }, items });
    if (changed && this.dev._postRoster) this.dev._postRoster();   // the row's 🖼
  }
  async _sendPreview(id, force) {
    const t = this.target, d = this._doc(id); if (!d) return;
    const m = { type: 'preview', target: { slug: t.slug, name: t.name }, id, kind: d.kind, file: d.rel };
    let raw = null;
    try {
      const st = t.docs && (id === 'plan' || this._inWsl(t, d)) ? t.docs[d.rel] : fs.statSync(d.file);
      if (!st) throw t.docsError ? new Error(t.docsError) : Object.assign(new Error('missing'), { code: 'ENOENT' });
      m.sig = [id, st.mtimeMs, st.size].join(':');
      if (!force && m.sig === this._pvSent) return;
      if (d.kind === 'md' && st.size > MAX_MD) m.note = 'Too large to show here. Open the file instead.';
      else raw = await this._readDoc(t, d);
      if (t !== this.target || (this._pvId && this._pvId !== id)) return;
    } catch (e) {
      if (id !== 'plan') return;   // a preview that just went away: its tab goes on the next poll
      m.sig = id + (e.code === 'ENOENT' ? ':none' : ':' + e.code);
      if (!force && m.sig === this._pvSent) return;
      if (e.code === 'ENOENT') m.missing = true; else m.note = 'Could not read ' + d.rel + ' (' + (e.code || e.message) + ')';
    }
    this._pvSent = m.sig;
    this._pvText = d.kind === 'md' ? raw : null;
    if (raw != null) m.html = d.kind === 'md' ? render(raw, { tasks: id === 'plan', start: id === 'plan' }) : previewDoc(raw, this._nonce);
    this._post(m);
  }
  // a markdown file of the diff, rendered whole as the selected row has it (a deleted one: as it was)
  async _sendMdView(t, sel, f) {
    const m = { type: 'mdView', target: { slug: t.slug, name: t.name }, sel, path: f.path };
    const [from, to] = this._revs(sel), gone = f.status === 'deleted';
    // the version it is compared with; an added or deleted file has only one
    const old = gone || f.untracked || f.status === 'added' ? null : git(t.wt, ['show', from + ':' + (f.from || f.path)]).catch(() => null);
    let text = null;
    if (sel === WORKING && !gone) {
      const fp = path.join(t.wt, f.path);
      try { text = t.docs ? await wslFiles.read(t.wt, f.path) : fs.lstatSync(fp).isFile() ? fs.readFileSync(fp, 'utf8') : null; } catch {}
    } else text = await git(t.wt, ['show', (gone ? from : to) + ':' + f.path]);
    const before = await old;
    if (t !== this.target) return;
    if (text == null) m.note = 'Could not read ' + f.path + '.';
    else if (text.length > MAX_MD) m.note = 'Too large to show here. Open the file instead.';
    else if (before == null || before.length > MAX_MD) m.html = render(text) || '<p></p>';
    else { const d = mddiff.renderDiff(before, text); m.html = d.html || '<p></p>'; m.diff = { changed: d.changed, added: d.added }; }
    this._post(m);
  }
  // live-refresh: a new/removed tab, or the shown document changed
  async _pollPreviews() {
    const t = this.target;
    if (!this.panel || !this.panel.visible || !t || this._polling === t) return;
    this._polling = t;
    try { if (await this._readDocs(t) || t !== this.target) return; } finally { if (this._polling === t) this._polling = null; }
    this._postPreviews();
    if (this._pvId) await this._sendPreview(this._pvId);
  }
  async _setTask(m) {
    const t = this.target, d = this._doc('plan'); if (!d) return;
    let ok = false;
    if (this._pvId === 'plan' && m.sig === this._pvSent && this._pvText != null) {
      try {
        if (this._inWsl(t, d)) {
          const next = pvs.ticked(await wslFiles.read(t.wt, d.rel), this._pvText, m.line, !!m.checked);
          ok = next !== null;
          if (ok) await wslFiles.write(t.wt, d.rel, next);
          await this._readDocs(t);
        } else ok = pvs.setTask(d.file, this._pvText, m.line, !!m.checked);
      }
      catch (e) { vscode.window.showErrorMessage('Could not update the plan: ' + e.message); }
      if (!ok) vscode.window.setStatusBarMessage('$(info) The plan changed in the meantime: reloaded, nothing written', 5000);
    }
    if (t === this.target) await this._sendPreview('plan', true);
  }
  async _hidePreview(id) {
    const t = this.target, p = this._previews().find((x) => x.id === id); if (!p) return;
    const d = this._doc(id);
    let to;
    if (this._inWsl(t, d)) {
      const ext = path.extname(p.file);
      to = path.join(t.wt, await wslFiles.hide(t.wt, d.rel, path.basename(p.file, ext), pvs.stamp(), ext));
      await this._readDocs(t);
      if (t !== this.target) return;
    } else to = pvs.hide(t.wt, p.file);
    // a mockup kept in .claude/previews and staged as well: both go, or the tab would stay
    const again = this._previews().find((x) => x.id === id);
    if (again && !t.docs) pvs.hide(t.wt, again.file);
    vscode.window.setStatusBarMessage('$(eye-closed) Moved to ' + path.relative(t.wt, to), 5000);
    if (this._pvId === id) this._pvId = null;
    this._postPreviews();
  }
  _stopPoll() { if (this._pvTimer) { clearInterval(this._pvTimer); this._pvTimer = null; } }

  // ---- loading ----
  refresh(now) {
    if (!this.panel || !this.target) return;
    if (!this.panel.visible) { this._stale = true; return; }
    this._stale = false;
    clearTimeout(this._deb);
    this._deb = setTimeout(() => this._loadList().catch(() => {}), now ? 0 : 400);
  }
  _post(m) { if (this.panel) this.panel.webview.postMessage(m); }
  _hideTests() { try { return fs.existsSync(this.testsFlag); } catch { return false; } }
  testsToggled() { this._post({ type: 'tests', hide: this._hideTests() }); }

  // one at a time per worktree: a change that arrives meanwhile is read right after, so frequent ones
  // can't keep a slow read from ever finishing
  async _loadList() {
    const t = this.target; if (!t) return;
    if (this._reading === t) { this._again = true; return; }
    this._reading = t; this._again = false;
    try { await this._readList(t); }
    finally { if (this._reading === t) { this._reading = null; if (this._again) { this._again = false; this.refresh(); } } }
  }
  async _readList(t) {
    if (!wsl.there(t.wt)) { this.forget(t.slug, t.name); return; }   // archived / removed
    const gen = ++this._gen, newTarget = this._listed !== t;
    this._listed = t;
    const fmt = '%H%x1f%h%x1f%an%x1f%ar%x1f%ad%x1f%s%x1e';
    const logOf = (extra) => ['log', '--no-color', '--date=format:%Y-%m-%d %H:%M', '--format=' + fmt].concat(extra);
    const parse = (out) => (out || '').split('\x1e').map((s) => s.replace(/^\r?\n/, '')).filter((s) => s.trim()).map((s) => {
      const p = s.split('\x1f');
      return { sha: p[0], short: p[1], author: p[2], when: p[3], date: p[4], subject: p[5] || '' };
    });
    const [head, counts, status, recent, ...rest] = await many(t.wt, [
      ['rev-parse', '--abbrev-ref', 'HEAD'],
      ['rev-list', '--left-right', '--count', '@{upstream}...HEAD'],
      ['status', '--porcelain=v1', '-z', '--untracked-files=all'],
      logOf(['--max-count=' + FALLBACK_COMMITS, 'HEAD']),
    ].concat(bases.ASK));
    if (head === null && status === null) {   // no answer at all, e.g. WSL is still starting: not "no changes"
      if (t !== this.target) return;
      if (this._listedFor !== t) this._post({ type: 'loading', target: { slug: t.slug, name: t.name }, text: 'Couldn’t read ' + t.name + ' yet. Trying again…' });
      clearTimeout(this._deb); this._deb = setTimeout(() => this.refresh(true), 3000);
      return;
    }
    const branch = (head || 'HEAD').trim();
    const { ref: base, why: baseWhy } = await bases.pick(t.wt, branch, this.dev.repoBase(t.slug), rest);
    let commits = base ? parse(await git(t.wt, logOf(['--max-count=' + MAX_COMMITS, base + '..HEAD']))) : [];
    const fallback = !commits.length;
    if (fallback) commits = parse(recent);
    if (gen !== this._gen || t !== this.target) return;
    let upstream = null;
    if (counts) { const [behind, ahead] = counts.trim().split(/\s+/).map(Number); upstream = { ahead: ahead || 0, behind: behind || 0 }; }
    // porcelain -z: a rename's second path is its own NUL field, so count entries with an XY prefix
    const changes = (status || '').split('\0').filter((e) => /^[ MADRCU?!]{2} /.test(e) && !e.startsWith('!!')).length;
    this._status = status || '';
    this._base = base;
    const sel = this.sel; this.sel = null;   // a pending explicit selection (terminal SHA link)
    this._post({ type: 'tests', hide: this._hideTests() });
    this._listedFor = t;
    this._post({ type: 'list', target: { slug: t.slug, name: t.name }, branch, base, baseWhy, upstream, fallback, commits, changes, sel });
    if (newTarget && t.docs) { await this._readDocs(t); if (t !== this.target) return; }
    this._postPreviews(true);
    if (newTarget) this._postApprovals();
    // live working-tree edits: re-send the shown diff even though the list didn't change
    if (this._shown === WORKING) this._loadDiff(WORKING);
    else if (this._shown === BRANCH && !fallback && this._branchOf !== base + ' ' + commits[0].sha) this._loadDiff(BRANCH);

  }

  async _loadDiff(sel) {
    const t = this.target; if (!t) return;
    this._shown = sel;
    if (sel === WORKING) {
      const r = await gitDiff(t.wt, ['diff', '--no-color', '--find-renames', 'HEAD']);
      if (t !== this.target) return;
      if (r.error) { this._post({ type: 'diff', sel, files: [], omitted: 0, error: r.error }); return; }
      const { files } = gp.parsePatch(r.out);
      const status = this._status != null ? this._status : (await git(t.wt, ['status', '--porcelain=v1', '-z', '--untracked-files=all'])) || '';
      const fresh = t.docs
        ? gp.untrackedFromPatch(status, await wslFiles.newFiles(t.wt, status.split('\0').filter((e) => e.startsWith('?? ')).map((e) => e.slice(3)), gp.UNTRACKED_MAX_BYTES).catch(() => ''))
        : gp.untrackedFromPorcelain(t.wt, status);
      if (t !== this.target) return;
      const all = await generated.mark(t.wt, 'HEAD', files.concat(fresh).sort((a, b) => a.path.localeCompare(b.path)));
      if (t !== this.target) return;
      this._post(Object.assign({ type: 'diff', sel }, gp.cap(all)));
      return;
    }
    if (sel === BRANCH) {
      const base = this._base; if (!base) return;
      const [mb, head] = await Promise.all([git(t.wt, ['merge-base', base, 'HEAD']), git(t.wt, ['rev-parse', 'HEAD'])]);
      const r = mb && head ? await gitDiff(t.wt, ['diff', '--no-color', '--find-renames', mb.trim(), head.trim()]) : { error: 'nothing in common with ' + base };
      if (t !== this.target) return;
      this._branchOf = base + ' ' + (head || '').trim(); this._mergeBase = (mb || '').trim();
      const all = await generated.mark(t.wt, 'HEAD', gp.parsePatch(r.out || '').files);
      if (t !== this.target) return;
      this._post(Object.assign({ type: 'diff', sel, error: r.error, base }, gp.cap(all)));
      return;
    }
    const [meta, r] = await Promise.all([
      git(t.wt, ['show', '--no-patch', '--date=format:%Y-%m-%d %H:%M', '--format=%H%x1f%h%x1f%an%x1f%ad%x1f%ar%x1f%s%x1f%b', sel]),
      gitDiff(t.wt, ['diff-tree', '-p', '--no-color', '--no-commit-id', '--find-renames', '--root', '--diff-merges=first-parent', sel]),
    ]);
    if (t !== this.target) return;
    const p = (meta || '').replace(/\s+$/, '').split('\x1f');
    const all = await generated.mark(t.wt, sel, gp.parsePatch(r.out || '').files);
    if (t !== this.target) return;
    this._post(Object.assign({ type: 'diff', sel, error: r.error }, gp.cap(all), {
      meta: { sha: p[0], short: p[1], author: p[2], date: p[3], when: p[4], subject: p[5] || '', body: (p[6] || '').trim() } }));
  }

  // ---- webview → host ----
  async _onMsg(m) {
    if (!m) return;
    const t = this.target;
    switch (m.cmd) {
      case 'ready': if (this._onSize) this._onSize({ width: m.width, screen: m.screen });
        this.testsToggled(); if (t) { if (!this._watch) this._watchTarget(); this._listedFor = null; this._postLoading(); this.refresh(true); } break;
      case 'refresh': this.refresh(true); break;
      case 'select': if (t) await this._loadDiff(m.sel); break;
      case 'preview': this._pvId = m.id || null; if (this._pvId) await this._sendPreview(this._pvId, m.sig == null || m.sig !== this._pvSent); break;
      case 'task': await this._setTask(m); break;
      case 'startTask': if (t && m.title) this.dev.startPlanItem(t.slug, t.name, String(m.title).replace(/[\x00-\x1f\x7f\s]+/g, ' ').trim().slice(0, 300)); break;
      case 'copyDoc': {
        const d = this._doc(m.id); if (!d) break;
        await vscode.env.clipboard.writeText(await this._readDoc(t, d));
        vscode.window.setStatusBarMessage('$(copy) Copied ' + d.rel, 2000);
        break;
      }
      case 'hideDoc': await this._hidePreview(m.id); break;
      case 'openDoc': { const d = this._doc(m.id); if (d && wsl.there(d.file)) await this._open(fileUri(d.file), d.rel); break; }
      case 'openRef': {
        const d = m.from ? { file: path.join(t.wt, String(m.from)) } : this._doc(m.id); if (!d || !m.file) break;
        const fp = pvs.resolveFile(t.wt, d.file, String(m.file));
        if (fp) await this._open(fileUri(fp), String(m.file), +m.line || 0);
        else vscode.window.setStatusBarMessage('$(info) ' + m.file + ' is not in this worktree', 4000);
        break;
      }
      case 'pick': await this.pick(); break;
      case 'base': await this.pickBase(); break;
      case 'decide': await this.dev._decide(+m.id, !!m.approve, m.approve && typeof m.body === 'string' ? m.body : undefined); break;
      case 'decideMany': if (Array.isArray(m.ids) && m.ids.length) await this.dev._decideMany(m.ids.map(Number), !!m.approve); break;
      case 'approvalsScope': this._apAll = !!m.all; this._apAuto = []; this._postApprovals(); break;
      case 'copy': await vscode.env.clipboard.writeText(m.text || ''); vscode.window.setStatusBarMessage('$(copy) Copied ' + String(m.text).slice(0, 12), 2000); break;
      case 'toggleTests': {
        try {
          if (this._hideTests()) fs.unlinkSync(this.testsFlag);
          else { fs.mkdirSync(path.dirname(this.testsFlag), { recursive: true }); fs.writeFileSync(this.testsFlag, ''); }
        } catch {}
        this.testsToggled();
        if (this.dev._postTests) this.dev._postTests();
        if (this.dev.gitView) this.dev.gitView.testsToggled();
        break;
      }
      case 'mdView': if (t && m.file) await this._sendMdView(t, m.sel, m.file); break;
      case 'openFile': if (t && m.file) await this._openFile(m.sel, m.file); break;
      case 'openNative': {
        if (!t || !m.file) return;
        const s = this._sides(m.sel, m.file);
        await vscode.commands.executeCommand('vscode.diff', s.left, s.right, s.title, { viewColumn: this._col(), preview: true });
        break;
      }
      case 'openAll': {
        if (!t || !Array.isArray(m.files) || !m.files.length) return;   // the files on show, so what's hidden stays hidden
        const title = t.name + ' — ' + (m.sel === WORKING ? 'uncommitted changes' : m.sel === BRANCH ? 'whole branch' : m.sel.slice(0, 7));
        await vscode.commands.executeCommand('vscode.changes', title, m.files.map((f) => { const s = this._sides(m.sel, f); return [fileUri(path.join(t.wt, f.path)), s.left, s.right]; }));
        break;
      }
    }
  }
  // vscode.open lets VS Code pick the editor (text, image preview, binary placeholder) instead of
  // showTextDocument's "seems to be binary" error. A file gone from disk opens read-only at its last revision.
  async _openFile(sel, f) {
    const wt = this.target.wt, fp = path.join(wt, f.path);
    let uri = null;
    if (f.status !== 'deleted' && wsl.there(fp)) uri = fileUri(fp);
    else if (f.status === 'deleted') uri = revUri(wt, f.path, this._revs(sel)[0]);
    else if (sel !== WORKING) uri = revUri(wt, f.path, this._revs(sel)[1]);
    if (!uri) { vscode.window.setStatusBarMessage('$(info) ' + f.path + ' is no longer on disk', 4000); return; }
    await this._open(uri, f.path);
  }
  async _open(uri, label, line) {
    const opts = { viewColumn: this._col(), preview: true };
    if (line) opts.selection = new vscode.Range(line - 1, 0, line - 1, 0);
    try { await vscode.commands.executeCommand('vscode.open', uri, opts); }
    catch {
      if (uri.scheme === 'file') await vscode.commands.executeCommand('revealInExplorer', uri).then(undefined, () => {});
      vscode.window.setStatusBarMessage('$(warning) Could not open ' + label, 4000);
    }
  }
  // the two sides of a selection
  _revs(sel) { return sel === BRANCH ? [this._mergeBase, (this._branchOf || '').split(' ')[1]] : sel === WORKING ? ['HEAD', ''] : [sel + '^', sel]; }
  _sides(sel, f) {
    const wt = this.target.wt, oldPath = f.from || f.path, base = path.posix.basename(f.path);
    if (sel === WORKING) {
      const left = f.untracked || f.status === 'added' ? revUri(wt, oldPath, '') : revUri(wt, oldPath, 'HEAD');
      const right = f.status === 'deleted' ? revUri(wt, f.path, '') : fileUri(path.join(wt, f.path));
      return { left, right, title: base + ' (Working Tree)' };
    }
    const [from, to] = this._revs(sel);
    const left = f.status === 'added' ? revUri(wt, oldPath, '') : revUri(wt, oldPath, from);
    const right = f.status === 'deleted' ? revUri(wt, f.path, '') : revUri(wt, f.path, to);
    return { left, right, title: base + ' (' + (sel === BRANCH ? 'whole branch' : sel.slice(0, 7)) + ')' };
  }
  // choose what this worktree is compared with: kept in its .claude-base, which `wtd pr` and `wtd review` go by too
  async pickBase() {
    const t = this.target; if (!t) return;
    const refs = ((await git(t.wt, ['for-each-ref', '--sort=-committerdate', '--format=%(refname)%09%(committerdate:relative)', 'refs/remotes/origin', 'refs/heads'])) || '').split('\n').filter(Boolean).map((l) => l.split('\t'));
    const remote = refs.filter(([r]) => r.startsWith('refs/remotes/origin/') && r !== 'refs/remotes/origin/HEAD');
    const names = (remote.length ? remote : refs).map(([r, when]) => ({ name: r.replace(/^refs\/(remotes\/origin|heads)\//, ''), when }));
    const now = (this._base || '').replace(/^origin\//, '');
    const it = await vscode.window.showQuickPick([{ label: '$(sparkle) Automatic', description: 'its PR’s base, else the branch it was started from', auto: true }]
      .concat(names.sort((a, b) => (b.name === now) - (a.name === now)).map((n) => ({ label: n.name, description: (n.name === now ? 'now · ' : '') + n.when, name: n.name }))),
      { title: 'Compare ' + t.name + ' with', placeHolder: 'Also where its PR goes and what reviews compare with' });
    if (!it || t !== this.target) return;
    try {
      if (t.docs) await wslFiles.write(t.wt, bases.FILE, it.auto ? '' : it.name + '\n');
      else if (it.auto) fs.rmSync(path.join(t.wt, bases.FILE), { force: true });
      else fs.writeFileSync(path.join(t.wt, bases.FILE), it.name + '\n');
    } catch (e) { vscode.window.showErrorMessage('Couldn’t save the branch to compare with: ' + e.message); return; }
    this.refresh(true);
    if (this.dev.gitView) this.dev.gitView.refresh();
  }
  async pick() {
    const wts = [...((this.dev.daemon && this.dev.daemon.wts) || new Map()).values()]
      .filter((w) => w.id !== '_dev' && w.slug && w.name).sort((a, b) => a.id.localeCompare(b.id));
    const it = await vscode.window.showQuickPick(wts.map((w) => ({ label: w.name, description: w.slug, w })),
      { placeHolder: 'Show changes for which worktree?', matchOnDescription: true });
    if (it) this.follow(it.w.slug, it.w.name);
  }
}

module.exports = { ChangesPanel, WORKING, BRANCH, previewDoc };
