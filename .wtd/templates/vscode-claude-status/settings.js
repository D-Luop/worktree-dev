// WorkTreeDev Settings: an editor-tab webview for repos, Claude/Codex accounts, role defaults, GitHub
// and the daemon/tray. All reads and writes go through wtd.exe (`wtd repo|account|env …`, JSON out),
// so this file is UI + plumbing only. No top-level `require('vscode')`: the build gate loads this
// module in plain node to parse-check the page script (settingsHtml).

const cp = require('child_process');
const wslpath = require('./wslpath.js');
const identities = require('./identities');
const { Logins } = require('./login.js');
const codex = require('./codexinstall.js');
const accountSides = require('./accountsides.js');
const peersUi = require('./peers.js');

// a customization layer from a webview message: { repo?, platform? }
const layerArgs = (m) => (m.repo ? ['--repo', m.repo] : []).concat(m.platform ? ['--platform', m.platform] : []);
const layerName = (m) => (m.repo ? 'every ' + m.repo + ' worktree' : 'every worktree') + (m.platform ? ' on ' + m.platform : '');

// where an item of a layer lives, relative to the layer's folder; null for anything that isn't a plain name
function customItemFile(kind, name) {
  if (!name || /[\\/]/.test(name) || name === '..') return null;
  return { skill: 'skills/' + name + '/SKILL.md', agent: 'agents/' + name, command: 'commands/' + name, rule: 'rules/' + name, tool: 'tools/' + name }[kind] || null;
}

// a command's answer: its last line, or the whole output when that's one spread-out document
function lastJson(out) {
  const t = out.trim();
  for (const s of [t.split('\n').pop() || 'null', t]) { try { return JSON.parse(s); } catch {} }
  return null;
}

// run `wtd <args…>`, streaming each output line to onLine; resolves with its last JSON line (or null)
function wtdStream(exe, args, onLine) {
  return new Promise((resolve, reject) => {
    // the caller is the user, even when VS Code was started from an agent's shell
    const env = Object.assign({}, process.env, { WTD_WORKTREE: '', CLAUDECODE: '' });
    const p = cp.spawn(exe, args, { windowsHide: true, env });
    let out = '', err = '', buf = '';
    p.stdout.on('data', (b) => {
      const s = b.toString(); out += s;
      if (onLine) { buf += s; let i; while ((i = buf.search(/[\r\n]/)) >= 0) { const l = buf.slice(0, i).trim(); buf = buf.slice(i + 1); if (l) onLine(l); } }
    });
    p.stderr.on('data', (b) => { const s = b.toString(); err += s; if (onLine) s.split(/[\r\n]+/).map((l) => l.trim()).filter(Boolean).forEach(onLine); });
    p.on('error', reject);
    p.on('close', (code) => {
      if (code !== 0) return reject(new Error((err.trim().split('\n').pop() || 'wtd ' + args.join(' ') + ' failed').replace(/^wtd \S+: /, '')));
      resolve(lastJson(out));
    });
  });
}

class SettingsPanel {
  // deps: { vscode, wtdExe(), media (Uri), daemon (DaemonClient|null), daemonInstalled(), toggleDaemon(want), restartToUpdate(), restartAll(), log(msg) }
  constructor(deps) { this.d = deps; this.panel = null; this._logins = new Map();
    this.signIns = new Logins({ command: (provider, name, peer) => this._loginCommand(provider, name, peer), post: (m) => this.post(m), done: () => this.reload(),
      copy: (t) => this.d.vscode.env.clipboard.writeText(t),
      openDefault: (u) => this.d.vscode.env.openExternal(u) });   // a string: a Uri would re-encode the link's query
  }

  open() {
    const vscode = this.d.vscode;
    if (this.panel) { this.panel.reveal(); this.reload(); return; }
    this.panel = vscode.window.createWebviewPanel('wtdSettings', 'WorkTreeDev Settings', vscode.ViewColumn.Active,
      { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [this.d.media] });
    const css = this.panel.webview.asWebviewUri(vscode.Uri.joinPath(this.d.media, 'codicon.css')).toString();
    this.panel.webview.html = settingsHtml().replace('__CODICON_HREF__', css);
    this.panel.webview.onDidReceiveMessage((m) => this._onMsg(m).catch((e) => this.d.log('settings: ' + (e && e.stack || e))));
    this.panel.onDidChangeViewState((e) => { if (e.webviewPanel.visible) this.reload(); });   // it may have been in the background for hours
    this.panel.onDidDispose(() => { this.panel = null; this.signIns.dispose(); });
    this._closeSub = vscode.window.onDidCloseTerminal((t) => {   // a login terminal finished → re-read accounts / GitHub
      if (this._logins.has(t)) { this._logins.delete(t); setTimeout(() => this.reload(), 500); }
    });
  }

  dispose() { this.signIns.dispose(); if (this._closeSub) this._closeSub.dispose(); if (this.panel) this.panel.dispose(); }

  post(m) { if (this.panel) this.panel.webview.postMessage(m); }

  // a daemon push (accounts/daemon state) → keep the page current while it's open
  onDaemonChange() { if (this.panel) this.post({ type: 'live', daemon: this._daemonState(), usage: this._usage(), update: this.d.daemon && this.d.daemon.update, peers: this.d.daemon && this.d.daemon.peers }); }

  _daemonState() { return { installed: this.d.daemonInstalled(), running: !!(this.d.daemon && this.d.daemon.running) }; }
  _usage() { return (this.d.daemon && this.d.daemon.accounts) || []; }

  // run `wtd <args>` → parsed JSON. onLine streams stdout lines (clone progress).
  wtd(args, onLine) { return wtdStream(this.d.wtdExe(), args, onLine); }

  _peers() { return (this.d.daemon && this.d.daemon.peers) || []; }
  _sides() { return accountSides.sides(this._peers(), (p) => peersUi.badge({ peer: p.name, platform: p.platform }).text.replace('🐧 ', '')); }
  _sideText(peer) { const s = this._sides().find((x) => x.peer === peer); return s ? s.text : peer || (process.platform === 'win32' ? 'Windows' : 'This computer'); }
  // `wtd <args>` on that side ('' = here)
  _on(peer, args) { return peer ? ['peer', 'run', peer, '--'].concat(args) : args; }

  _loginCommand(provider, name, peer) {
    const p = peer && this._peers().find((x) => x.name === peer);
    return (p && accountSides.login(p.command, provider, name)) || [this.d.wtdExe(), ['account', 'login', provider, name, '--paste']];
  }

  // the account folder on that side, with the settings of its default login; fine if it's there
  async _addAccount(provider, name, peer) {
    if (name === 'default') return;
    try { await this.wtd(this._on(peer, ['account', 'add', provider, name])); }
    catch (e) { if (!/already exists/.test(e.message)) throw e; }
  }

  async reload(refreshPlatforms) {
    if (!this.panel) return;
    const linked = Promise.all(this._sides().map((s) => this.wtd(this._on(s.peer, ['account', 'ls']))
      .then((accounts) => Object.assign(s, { accounts: Array.isArray(accounts) ? accounts : [] }), (e) => Object.assign(s, { accounts: [], error: e.message }))));
    const [repos, accounts, env, config, custom, update, platforms, platformConfig, installs, automation] = await Promise.all([
      this.wtd(['repo', 'ls']).catch((e) => ({ error: e.message })),
      this.wtd(['account', 'ls']).catch((e) => ({ error: e.message })),
      this.wtd(['env']).catch((e) => ({ error: e.message })),
      this.wtd(['repo', 'config']).catch(() => ({})),
      this.wtd(['custom', 'ls']).catch(() => ({})),
      this.wtd(['update', 'status']).catch(() => null),
      this.wtd(['platforms'].concat(refreshPlatforms ? ['--refresh'] : [])).then((l) => l.filter((p) => p.kind !== 'peer')).catch(() => []),
      this.wtd(['config', 'platform']).catch(() => ({})),
      this.wtd(['migrate', 'scan']).catch((e) => ({ error: e.message })),
      this.wtd(['automation', 'ls']).catch(() => null),
    ]);
    const there = (await linked).map((s) => Object.assign(s, { codex: !codex.missing(null, platforms, '').some((x) => x.id === (this._peers().find((p) => p.name === s.peer) || {}).platform) }));
    const own = Array.isArray(accounts) ? accounts : [];
    const accountCards = accountSides.cards(own, { text: this._sideText(''), codex: !!env.codex }, there.filter((s) => !s.error));
    this._codexMissing = codex.missing(env, platforms, process.platform);
    identities.load(this._ids());
    this.post({ type: 'data', accountCards, sides: there, here: this._sideText(''), codexMissing: this._codexMissing.map((p) => p.text), codexBusy: !!this._codexBusy, editor: this._editor(), repos, accounts, env, config, custom, update, platforms, platformConfig, installs, automation, peers: (this.d.daemon && this.d.daemon.peers) || [], os: process.platform, daemon: this._daemonState(), usage: this._usage() });
  }

  // the panel's own VS Code settings
  _editor() { const c = this.d.vscode.workspace.getConfiguration('claudeStatus'); return { sessionShell: c.get('sessionShell', true), sharedShell: c.get('sharedShell', true), shellLog: c.get('shellLog', true) }; }
  reloadEditor() { if (this.panel) this.post({ type: 'editor', editor: this._editor() }); }

  _ids() { return { wtd: (a) => this.wtd(a), post: (m) => this.post(m), exe: () => this.d.wtdExe() }; }

  terminal(name, env, command, why) {
    const vscode = this.d.vscode;
    const t = vscode.window.createTerminal({ name, env: env || {}, location: vscode.TerminalLocation.Editor });
    this._logins.set(t, true);
    t.show();
    t.sendText(command);
    if (why) vscode.window.showInformationMessage(why);
  }

  async _onMsg(m) {
    if (!m || !m.op) return;
    const vscode = this.d.vscode;
    const done = (ok, extra) => this.post(Object.assign({ type: 'done', op: m.op, key: m.key, ok }, extra || {}));
    const run = async (args, onLine, after) => {
      try { const r = await this.wtd(args, onLine); done(true, { result: r }); if (after !== false) this.reload(); return r; }
      catch (e) {
        done(false, { error: e.message });
        if (!m.key) vscode.window.showErrorMessage('Settings: ' + e.message);   // no card to show it on
        return null;
      }
    };
    switch (m.op) {
      case 'ready': case 'reload': return this.reload();

      // --- repos ---
      case 'repoAdd': {
        const args = m.local ? ['repo', 'add', '--new', m.slug] : ['repo', 'add', m.slug, m.url];
        return run(args, (line) => this.post({ type: 'log', op: m.op, key: m.key, line }));
      }
      case 'repoFetch':
        return run(['repo', 'fetch', m.slug], (line) => this.post({ type: 'log', op: m.op, key: m.key, line }));
      case 'repoRm': {
        const ch = await vscode.window.showWarningMessage('Remove repository "' + m.slug + '"?', {
          modal: true, detail: 'Unregisters it from WorkTreeDev. "Remove + delete clone" also deletes repos/' + m.slug + '/ (the bare clone). Nothing on GitHub is touched.',
        }, 'Remove', 'Remove + delete clone');
        if (!ch) return done(false, { cancelled: true });
        return run(['repo', 'rm', m.slug].concat(ch === 'Remove + delete clone' ? ['--delete-clone'] : []));
      }
      case 'platformSet': return run(['config', 'platform'].concat(m.repo ? ['--repo', m.repo] : [], [m.value || '--clear']));
      case 'platformsRefresh': return this.reload(true);
      case 'boardSet': return run(['board', 'set', m.slug, m.value || '--clear']);
      case 'baseSet': return run(['repo', 'set-base', m.slug, m.value || '--clear']);
      case 'reviewFor': return run(['account', 'review-for', m.owner, m.value || '--clear']);

      // --- peers ---
      case 'peerDetect': return run(['peer', 'detect'], null, false);
      case 'peerAdd': return run(['peer', 'add', m.name, '--'].concat(m.command));
      case 'peerOn': return run(['peer', 'on', m.name], null);
      case 'peerOff': {
        const n = [...((this.d.daemon && this.d.daemon.wts) || new Map()).values()].filter((w) => w.peer === m.name && w.hosted).length;
        const ok = await vscode.window.showWarningMessage('Turn off WSL (' + m.name + ')?', { modal: true,
          detail: 'Its worktrees leave this list and its daemon stops. ' + (n ? n + ' agent session' + (n === 1 ? '' : 's') + ' running there will end. ' : '') + 'Nothing is deleted: turn it on again to get them back.' }, 'Turn off');
        return ok ? run(['peer', 'off', m.name]) : done(false, { cancelled: true });
      }
      case 'peerRm': return run(['peer', 'rm', m.name]);
      case 'peerRetry': return run(['peer', 'retry', m.name], null, false);

      // --- worktrees of another install ---
      case 'migratePick': {
        const pick = await vscode.window.showOpenDialog({ canSelectFolders: true, canSelectFiles: false, canSelectMany: false,
          openLabel: 'Migrate from here', title: 'The other install’s folder (it has .wtd and worktrees in it)' });
        if (!pick || !pick[0]) return done(false, { cancelled: true });
        return run(['migrate', 'link', pick[0].fsPath]);
      }
      case 'migrateLink': return run(['migrate', 'link', m.dir]);
      case 'migrateUnlink': return run(['migrate', 'unlink', m.dir]);
      case 'repoSetGithub': return run(['repo', 'set-github', m.slug, JSON.stringify(m.github)]);
      case 'repoTest': return run(['repo', 'test-issues', m.slug], null, false);
      case 'projectFields': return run(['repo', 'project-fields', m.owner, String(m.number)], null, false);

      // --- accounts ---
      case 'accountAdd': {   // on every side picked; one that has it already is only signed in to
        const failed = [];
        for (const peer of m.peers) {
          try { await this._addAccount(m.provider, m.name, peer); this.signIns.start(m.provider, m.name, peer); }
          catch (e) { failed.push(this._sideText(peer) + ': ' + e.message); }
        }
        done(!failed.length, failed.length ? { error: failed.join(' ') } : {});
        return this.reload();
      }
      case 'accountLogin':
        if (m.peer) try { await this._addAccount(m.provider, m.name, m.peer); } catch (e) { return vscode.window.showErrorMessage(this._sideText(m.peer) + ': ' + e.message); }
        return this.signIns.start(m.provider, m.name, m.peer);
      case 'loginOpen': return this.signIns.open(m.key, m.place);
      case 'loginCode': return this.signIns.code(m.key, m.code);
      case 'loginCancel': return this.signIns.cancel(m.key);
      case 'accountRm': {
        const ch = await vscode.window.showWarningMessage('Remove the ' + m.provider + ' account "' + m.name + '"' + (m.peer ? ' from ' + this._sideText(m.peer) : '') + '?',
          { modal: true, detail: 'Deletes ' + m.dir + (m.peer ? ' in ' + this._sideText(m.peer) : '') + ' — its login and local history. Roles that used it fall back to the default login.' }, 'Remove account');
        if (ch !== 'Remove account') return done(false, { cancelled: true });
        return run(this._on(m.peer, ['account', 'rm', m.provider, m.name]));
      }
      case 'roleSet': return run(this._on(m.peer, ['account', 'use', m.role, m.target]));
      case 'installCodex':
        if (!this._codexBusy && (this._codexMissing || []).length) {
          this._codexBusy = true;
          this.post({ type: 'codex', busy: true });
          const r = await codex.install(this._codexMissing, process.platform);
          this._codexBusy = false;
          await this.reload(true);
          this.post({ type: 'codex', results: r });
        }
        return;

      // --- GitHub ---
      case 'ghLogin':
        return this.terminal('GitHub login', {}, 'gh auth login --hostname github.com --git-protocol https --web --scopes "read:project,project"',
          'Follow the browser prompt; close the terminal when it says "Logged in".');
      case 'ghScopes':
        return this.terminal('GitHub: project access', {}, 'gh auth refresh --hostname github.com -s read:project,project',
          'Grant the project scopes in the browser, then close the terminal.');

      // --- repos folder ---
      case 'reposDirPick': {
        const pick = await vscode.window.showOpenDialog({ canSelectFolders: true, canSelectFiles: false, canSelectMany: false,
          openLabel: 'Use as repos folder', title: 'The folder that holds your git clones' });
        if (!pick || !pick[0]) return done(false, { cancelled: true });
        return run(['repo', 'set-dir', pick[0].fsPath]);
      }
      // the same dialog, opened inside a distro (it can't be browsed to from the usual places)
      case 'reposDirPickWsl': {
        const distros = (await this.wtd(['platforms']).catch(() => [])).filter((p) => p.kind === 'wsl');
        if (!distros.length) return done(false, { error: 'No WSL distro found.' });
        const d = distros.length === 1 ? distros[0] : ((await vscode.window.showQuickPick(distros.map((p) => ({ label: p.distro, description: p.default_user ? 'as ' + p.default_user : '', p })),
          { title: 'Repos folder in WSL', placeHolder: 'Which distro?' })) || {}).p;
        if (!d) return done(false, { cancelled: true });
        const pick = await vscode.window.showOpenDialog({ canSelectFolders: true, canSelectFiles: false, canSelectMany: false,
          defaultUri: vscode.Uri.file(wslpath.home(d.distro, d.default_user)), openLabel: 'Use as repos folder', title: 'The folder in ' + d.distro + ' that holds your git clones' });
        if (!pick || !pick[0]) return done(false, { cancelled: true });
        return run(['repo', 'set-dir', pick[0].fsPath]);
      }
      case 'reposDirClear': return run(['repo', 'set-dir', '--clear']);

      case 'identity':
        return identities.onMsg(this._ids(), m, async (name) => await vscode.window.showWarningMessage('Remove the identity "' + name + '"?',
          { modal: true, detail: 'Its repos are no longer guarded. No repo or login is touched.' }, 'Remove') === 'Remove');

      // --- guardrails ---
      case 'guardSave': return run(['repo', 'set-guardrails', m.slug, JSON.stringify(m.value)]);

      // --- customizations (a layer = global | --repo s, optionally --platform os) ---
      case 'customOpen': {
        const r = await this.wtd(['custom', 'dir'].concat(layerArgs(m)));
        if (r && r.path) await vscode.env.openExternal(vscode.Uri.file(r.path));
        return;
      }
      case 'customShow': {   // open one item's file: a skill's SKILL.md, a subagent, a command, a rule, a tool
        const file = customItemFile(m.kind, m.name);
        const r = file && await this.wtd(['custom', 'dir'].concat(layerArgs(m)));
        if (!r || !r.path) return;
        const fp = require('path').join(r.path, file);
        const st = require('fs').statSync(fp, { throwIfNoEntry: false });
        if (!st) { vscode.window.showWarningMessage('No longer there: ' + fp); return this.reload(); }
        if (st.isDirectory()) { await vscode.env.openExternal(vscode.Uri.file(fp)); return; }
        await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(fp), { preview: false });
        return;
      }
      case 'customNew': {   // skill | agent | command | rule
        const name = await vscode.window.showInputBox({ title: 'New ' + m.kind + ' — ' + layerName(m), prompt: 'Its name — letters, digits, - or _',
          placeHolder: m.kind === 'skill' ? 'e.g. deploy-check' : m.kind === 'agent' ? 'e.g. db-expert' : m.kind === 'command' ? 'e.g. fix-lint' : 'e.g. sql-style',
          validateInput: (v) => (/^[A-Za-z0-9_-]{1,64}$/.test(v) ? null : 'Letters, digits, - or _') });
        if (!name) return;
        const r = await this.wtd(['custom', 'new', m.kind, name].concat(layerArgs(m))).catch((e) => { vscode.window.showErrorMessage(e.message); return null; });
        if (r && r.path) await vscode.window.showTextDocument(vscode.Uri.file(r.path), { preview: false });
        return this.reload();
      }
      case 'customToggle': {   // disable / re-enable an item (e.g. a built-in skill) in this layer
        await this.wtd(['custom', m.on ? 'enable' : 'disable', m.item].concat(layerArgs(m))).catch((e) => vscode.window.showErrorMessage(e.message));
        return this.reload();
      }
      case 'customEdit': {   // CLAUDE.md / AGENTS.md additions or hooks.json, created on first edit
        const r = await this.wtd(['custom', 'dir'].concat(layerArgs(m)));
        if (!r || !r.path) return;
        const fp = require('path').join(r.path, m.file), fs = require('fs');
        const who = layerName(m);
        if (!fs.existsSync(fp)) fs.writeFileSync(fp, m.file === 'hooks.json'
          ? '{\n  "hooks": {\n  }\n}\n'
          : m.file === 'AGENTS.md'
            ? '<!-- Codex instructions for ' + who + ' (added to AGENTS.override.md). Re-applied on each open. -->\n\n'
            : '<!-- Added to the CLAUDE.md of ' + who + '. Re-applied on each open. -->\n\n');
        await vscode.window.showTextDocument(vscode.Uri.file(fp), { preview: false });
        return this.reload();
      }
      case 'customApply': return run(['custom', 'apply', '--all']);

      // --- daemon / tray ---
      case 'daemonToggle': this.d.toggleDaemon(m.want); return;
      case 'trayLogon': return run(['tray', '--logon', m.on ? 'on' : 'off']);
      case 'traySpawn': return run(['tray', '--spawn'], null, false);

      case 'editorSet':
        if (!(m.name in this._editor())) return;
        return vscode.workspace.getConfiguration('claudeStatus').update(m.name, !!m.on, vscode.ConfigurationTarget.Global);
      case 'autoSet': return run(['automation', 'set', m.name, m.on ? 'on' : 'off'].concat(m.account ? ['--account', m.account] : []));

      // --- updates ---
      case 'updConfig': return run(['update', 'config', m.flag, m.value]);
      case 'updCheck': return run(['update']);
      case 'updSetup': {
        const n = [...((this.d.daemon && this.d.daemon.wts) || new Map()).values()].filter((w) => w.hosted).length;
        const AND_RELOAD = 'Update and reload';
        const go = await vscode.window.showWarningMessage('Update WorkTreeDev?', { modal: true,
          detail: (n ? n + ' agent session' + (n === 1 ? '' : 's') + ' will restart. Any turn in progress is interrupted; sessions reopen by themselves and keep their conversations.' : 'No agent sessions are running.')
            + '\n\nThis window has to reload to use the new panel: “' + AND_RELOAD + '” does that as soon as the update is in.' }, AND_RELOAD, 'Update');
        if (!go) return done(false, { cancelled: true });
        const r = await run(['update', 'setup'], (line) => {
          const p = /^peer ([\w-]+)$/.exec(line);
          if (p) this.post({ type: 'setup', text: 'Updating ' + p[1] + '…' });
          else if (/^\d+%$/.test(line)) this.post({ type: 'setup', text: 'Downloading — ' + line });
          else if (line === 'installing') this.post({ type: 'setup', text: 'Installing…' });
        });
        if (!r || !r.updated) return;
        // a side that failed stays on screen instead of being reloaded away
        if (go === AND_RELOAD && (r.peers || []).every((p) => p.ok)) return vscode.commands.executeCommand('workbench.action.reloadWindow');
        if (await vscode.window.showInformationMessage('WorkTreeDev is now ' + r.updated + '. Reload this window to use its new panel.', 'Reload window')) vscode.commands.executeCommand('workbench.action.reloadWindow');
        return;
      }
      case 'reloadWindow': vscode.commands.executeCommand('workbench.action.reloadWindow'); return;
      case 'updApply': this.d.restartToUpdate(); return;
      case 'restartAll': this.d.restartAll(); return;
    }
  }
}

function settingsHtml() {
  return `<!DOCTYPE html><html><head><meta charset="utf-8">
<link rel="stylesheet" href="__CODICON_HREF__">
<style>
  :root{--gap:14px;}
  body{margin:0;padding:0;font:13px var(--vscode-font-family);color:var(--vscode-foreground);background:var(--vscode-editor-background);}
  .codicon{font-size:14px;line-height:1;vertical-align:-2px;}
  a{color:var(--vscode-textLink-foreground);text-decoration:none;cursor:pointer;} a:hover{text-decoration:underline;}
  .mono{font-family:var(--vscode-editor-font-family);font-size:12px;}
  .muted{color:var(--vscode-descriptionForeground);}
  .layout{display:flex;max-width:1080px;margin:0 auto;padding:22px 24px 60px;gap:28px;}
  nav{position:sticky;top:22px;align-self:flex-start;width:170px;flex:none;}
  nav .ttl{font-size:18px;font-weight:600;margin:0 0 14px 8px;}
  nav a{display:flex;align-items:center;gap:8px;padding:5px 8px;border-radius:4px;color:var(--vscode-foreground);text-decoration:none;}
  nav a:hover{background:var(--vscode-list-hoverBackground);text-decoration:none;}
  nav a.on{background:var(--vscode-list-activeSelectionBackground);color:var(--vscode-list-activeSelectionForeground);}
  main{flex:1;min-width:0;}
  section{margin-bottom:36px;scroll-margin-top:16px;}
  h2{font-size:15px;font-weight:600;margin:0 0 4px;display:flex;align-items:center;gap:8px;}
  .lead{margin:0 0 var(--gap);color:var(--vscode-descriptionForeground);max-width:680px;line-height:1.5;}
  h3{font-size:11px;font-weight:600;letter-spacing:.5px;text-transform:uppercase;color:var(--vscode-descriptionForeground);margin:18px 0 8px;}

  .card{border:1px solid var(--vscode-panel-border,rgba(127,127,127,.25));border-radius:6px;background:var(--vscode-sideBar-background,transparent);margin-bottom:10px;}
  .card .hd{display:flex;align-items:center;gap:10px;padding:10px 12px;}
  .card .hd .main{flex:1;min-width:0;}
  .card .name{font-weight:600;display:flex;align-items:center;gap:8px;flex-wrap:wrap;}
  .card .hd.side{border-top:1px solid var(--vscode-panel-border,rgba(127,127,127,.2));padding-left:24px;}
  .card .sub{color:var(--vscode-descriptionForeground);font-size:12px;margin-top:2px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}
  .card .body{border-top:1px solid var(--vscode-panel-border,rgba(127,127,127,.2));padding:12px;}
  .ico{width:30px;height:30px;border-radius:6px;display:flex;align-items:center;justify-content:center;flex:none;
       background:var(--vscode-badge-background);color:var(--vscode-badge-foreground);font-weight:600;}
  .ico .codicon{font-size:16px;}
  .chip{display:inline-flex;align-items:center;gap:4px;font-size:11px;font-weight:400;padding:1px 7px;border-radius:9px;line-height:16px;
        border:1px solid var(--vscode-panel-border,rgba(127,127,127,.35));color:var(--vscode-descriptionForeground);}
  button.chip.open{font-family:inherit;background:transparent;color:inherit;cursor:pointer;}
  button.chip.open:hover{background:var(--vscode-toolbar-hoverBackground,rgba(128,128,128,.2));border-color:var(--vscode-focusBorder);}
  .chip.ok{color:var(--vscode-testing-iconPassed,#3fb950);border-color:currentColor;}
  .chip.warn{color:var(--vscode-editorWarning-foreground,#d2a000);border-color:currentColor;}
  .chip.role{background:var(--vscode-badge-background);color:var(--vscode-badge-foreground);border-color:transparent;}
  .acts{display:flex;align-items:center;gap:4px;flex:none;}

  button{font:inherit;cursor:pointer;border-radius:3px;border:1px solid var(--vscode-button-border,transparent);padding:4px 11px;display:inline-flex;align-items:center;gap:6px;}
  button.primary{background:var(--vscode-button-background);color:var(--vscode-button-foreground);}
  button.primary:hover{background:var(--vscode-button-hoverBackground);}
  button.secondary{background:var(--vscode-button-secondaryBackground);color:var(--vscode-button-secondaryForeground);}
  button.secondary:hover{background:var(--vscode-button-secondaryHoverBackground);}
  button.icon{background:none;border:none;padding:4px;color:var(--vscode-icon-foreground);}
  button.icon:hover{background:var(--vscode-toolbar-hoverBackground);}
  button.icon.danger:hover{color:var(--vscode-errorForeground);}
  button:disabled{opacity:.5;cursor:default;}
  button:focus-visible{outline:1px solid var(--vscode-focusBorder);outline-offset:1px;}

  .row{display:flex;gap:12px;align-items:flex-start;margin-bottom:12px;}
  .row label.k{width:150px;flex:none;padding-top:5px;}
  .row .v{flex:1;min-width:0;}
  .help{font-size:12px;color:var(--vscode-descriptionForeground);margin-top:4px;line-height:1.45;}
  input[type=text],select{font:inherit;color:var(--vscode-input-foreground);background:var(--vscode-input-background);
       border:1px solid var(--vscode-input-border,var(--vscode-panel-border,transparent));border-radius:2px;padding:4px 6px;width:100%;max-width:420px;box-sizing:border-box;}
  select{background:var(--vscode-dropdown-background);color:var(--vscode-dropdown-foreground);border-color:var(--vscode-dropdown-border,transparent);}
  input[type=text]:focus,select:focus,textarea:focus{outline:none;border-color:var(--vscode-focusBorder);}
  textarea{font-family:var(--vscode-editor-font-family);font-size:12px;color:var(--vscode-input-foreground);background:var(--vscode-input-background);
       border:1px solid var(--vscode-input-border,var(--vscode-panel-border,transparent));border-radius:2px;padding:4px 6px;width:100%;max-width:520px;box-sizing:border-box;resize:vertical;}
  input::placeholder{color:var(--vscode-input-placeholderForeground);}
  .seg{display:inline-flex;border:1px solid var(--vscode-panel-border,rgba(127,127,127,.35));border-radius:4px;overflow:hidden;}
  .seg button{border:none;border-radius:0;background:none;color:var(--vscode-foreground);padding:4px 12px;}
  .seg button+button{border-left:1px solid var(--vscode-panel-border,rgba(127,127,127,.35));}
  .seg button.on{background:var(--vscode-inputOption-activeBackground,rgba(0,127,212,.4));color:var(--vscode-inputOption-activeForeground,inherit);}
  .chk{display:inline-flex;align-items:center;gap:6px;margin:2px 12px 2px 0;cursor:pointer;}
  .toggle{display:flex;align-items:center;gap:8px;cursor:pointer;}
  .note{display:flex;gap:8px;align-items:flex-start;padding:8px 10px;border-radius:4px;margin:8px 0;line-height:1.45;
        background:var(--vscode-textBlockQuote-background,rgba(127,127,127,.1));border-left:3px solid var(--vscode-textLink-foreground);}
  .note.warn{border-left-color:var(--vscode-editorWarning-foreground,#d2a000);}
  .note.err{border-left-color:var(--vscode-errorForeground);}
  .note.ok{border-left-color:var(--vscode-testing-iconPassed,#3fb950);}
  .log{font-family:var(--vscode-editor-font-family);font-size:12px;max-height:160px;overflow:auto;white-space:pre-wrap;margin-top:8px;padding:6px 8px;
       background:var(--vscode-terminal-background,var(--vscode-editor-background));border:1px solid var(--vscode-panel-border,transparent);border-radius:3px;}
  .bars{display:flex;gap:16px;margin-top:6px;}
  .bar{display:flex;align-items:center;gap:6px;font-size:11px;color:var(--vscode-descriptionForeground);}
  .track{width:90px;height:4px;border-radius:2px;background:var(--vscode-input-background,rgba(127,127,127,.2));overflow:hidden;}
  .fill{height:100%;border-radius:2px;}
  .empty{padding:14px;color:var(--vscode-descriptionForeground);}
  .grid2{display:grid;grid-template-columns:1fr;gap:0;}
  .spin{animation:sp 1s linear infinite;display:inline-block;} @keyframes sp{to{transform:rotate(360deg);}}
</style></head><body>
<div class="layout">
  <nav id="nav">
    <div class="ttl">Settings</div>
    <a data-to="repos"><i class="codicon codicon-repo"></i>Repositories</a>
    <a data-to="accounts"><i class="codicon codicon-account"></i>Accounts</a>
    <a data-to="migrate"><i class="codicon codicon-history"></i>Migrate</a>
    <a data-to="defaults"><i class="codicon codicon-settings"></i>Defaults</a>
    <a data-to="identities"><i class="codicon codicon-person"></i>Identities</a>
    <a data-to="guardrails"><i class="codicon codicon-shield"></i>PR guardrails</a>
    <a data-to="custom"><i class="codicon codicon-extensions"></i>Customizations</a>
    <a data-to="platforms"><i class="codicon codicon-vm"></i>Platforms</a>
    <a data-to="peers"><i class="codicon codicon-remote"></i><span id="navPeers">Other side</span></a>
    <a data-to="github"><i class="codicon codicon-github"></i>GitHub</a>
    <a data-to="terminals"><i class="codicon codicon-terminal"></i>Terminals</a>
    <a data-to="automation"><i class="codicon codicon-zap"></i>Automation</a>
    <a data-to="daemon"><i class="codicon codicon-server-process"></i>Daemon<span id="navTray"> &amp; tray</span></a>
    <a data-to="updates"><i class="codicon codicon-cloud-download"></i>Updates</a>
  </nav>
  <main id="main"><div class="empty"><i class="codicon codicon-loading spin"></i> Loading…</div></main>
</div>
<script>
  const vsc = acquireVsCodeApi();
  window.addEventListener('error', e => { try{ vsc.postMessage({op:'jsError', msg:String(e.message||e)}); }catch(_){} });
  let D = null;                       // last data payload
  const ui = { open:{}, addMode:'clone', logs:{}, busy:{}, results:{}, forms:{}, fields:{}, logins:{}, filter:{}, loginPlace:(vsc.getState()||{}).loginPlace||'default' };
  const esc = s => String(s==null?'':s).replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
  const ico = (n,x) => '<i class="codicon codicon-'+n+(x?' '+x:'')+'"></i>';
  const send = m => vsc.postMessage(m);
  const busy = k => !!ui.busy[k];
  function col(p){ return p>=90?'var(--vscode-charts-red,#e5534b)':p>=70?'var(--vscode-charts-yellow,#d2a000)':'var(--vscode-charts-green,#3fb950)'; }

  // ---------- Repositories ----------
  function ghSummary(r){
    const g=r.github||{}; const s=g.issueSource;
    if(!s) return (r.github_detected?'GitHub '+r.github_detected+' · ':'')+'no issue source';
    if(s.kind==='repo') return 'Issues from '+s.repo;
    return 'Project #'+s.number+' ('+s.owner+')'+(s.offer&&s.offer.length?' · '+s.offer.join(', '):'');
  }
  // Repos worth seeing at a glance; the rest fold into one row, with a filter once opened
  function foldRepos(id, repos, keep, show, card){
    const main=[], rest=[]; const k='fold:'+id, open=!!ui.open[k];
    // an expanded card stays in view when the row folds, and where it is while it's open
    repos.forEach(r=>(keep(r)||(!open&&card&&ui.open[card+r.slug])?main:rest).push(r));
    if(rest.length<4) return repos.map(show).join('');
    const q=(ui.filter[id]||'').trim().toLowerCase(), hits=rest.filter(r=>r.slug.toLowerCase().includes(q));
    return main.map(show).join('')
      +'<div style="display:flex;gap:10px;align-items:center;margin:8px 0;min-height:30px"><a data-act="toggle" data-k="'+k+'">'+ico(open?'chevron-down':'chevron-right')+' '+rest.length+(main.length?' more':'')+' repos</a>'
      +(open?'<input type="text" id="filter:'+id+'" data-filter="'+id+'" value="'+esc(ui.filter[id]||'')+'" placeholder="Filter by name" style="max-width:240px">':'')+'</div>'
      +(open?(hits.map(show).join('')||'<div class="empty">No repo matches.</div>'):'');
  }
  function repoCard(r){
    const k='repo:'+r.slug, open=!!ui.open[k];
    const badges=[
      r.default_branch?'<span class="chip">'+ico('git-branch')+esc(r.default_branch)+'</span>':'',
      '<span class="chip">'+r.worktrees+' worktree'+(r.worktrees===1?'':'s')+(r.archived?' · '+r.archived+' archived':'')+'</span>',
      r.local_only?'<span class="chip warn">local only</span>':'',
      !r.cloned?'<span class="chip warn">not cloned</span>':'',
      r.kind==='folder'?'<span class="chip" title="A clone in your repos folder">'+ico('folder')+'folder</span>':'',
    ].join('');
    const log=ui.logs[k]?'<div class="log">'+esc(ui.logs[k].join('\\n'))+'</div>':'';
    return '<div class="card"><div class="hd">'
      +'<div class="ico">'+ico('repo')+'</div>'
      +'<div class="main"><div class="name"><span>'+esc(r.slug)+'</span>'+badges+'</div>'
      +'<div class="sub mono" title="'+esc(r.url)+'">'+esc(r.kind==='folder'?r.path:(r.local_only?'local repository (no remote yet)':r.url))+'</div>'
      +'<div class="sub">'+ico('issues')+' '+esc(ghSummary(r))+'</div></div>'
      +'<div class="acts">'
      +(r.local_only?'':'<button class="icon" title="Fetch from origin" data-act="repoFetch" data-slug="'+esc(r.slug)+'"'+(busy(k)?' disabled':'')+'>'+ico(busy(k)?'loading':'sync', busy(k)?'spin':'')+'</button>')
      +'<button class="icon" title="GitHub link & issue source" data-act="toggle" data-k="'+k+'">'+ico(open?'chevron-up':'chevron-down')+'</button>'
      +(r.kind==='folder'?'':'<button class="icon danger" title="Remove repository" data-act="repoRm" data-slug="'+esc(r.slug)+'"'+(r.worktrees||r.archived?' disabled':'')+'>'+ico('trash')+'</button>')
      +'</div></div>'
      +(open?'<div class="body">'+ghForm(r)+'</div>':'')+(log&&!open?'<div class="body">'+log+'</div>':'')
      +'</div>';
  }
  function ghForm(r){
    const k='repo:'+r.slug;
    const f = ui.forms[k] || (ui.forms[k] = JSON.parse(JSON.stringify(r.github||{})));
    const src = f.issueSource || null; const kind = src?src.kind:'none';
    const ghRepo = f.repo || r.github_detected || '';
    let h = '<div class="row"><label class="k">GitHub repository</label><div class="v"><input type="text" data-f="repo" data-k="'+k+'" value="'+esc(f.repo||'')+'" placeholder="'+esc(r.github_detected||'owner/name')+'">'
      +'<div class="help">Where the code lives. Detected from the clone URL when left blank.</div></div></div>'
      +'<div class="row"><label class="k">Issue source</label><div class="v"><div class="seg">'
      +['none:None','repo:Repo issues','project:Project board'].map(x=>{const [v,l]=x.split(':'); return '<button data-act="kind" data-k="'+k+'" data-v="'+v+'" class="'+(kind===v?'on':'')+'">'+l+'</button>';}).join('')
      +'</div><div class="help">What New Session offers to work on for this repo.</div></div></div>';
    if(kind==='repo'){
      h += '<div class="row"><label class="k">Issues repository</label><div class="v"><input type="text" data-f="src.repo" data-k="'+k+'" value="'+esc(src.repo||ghRepo)+'" placeholder="owner/name"><div class="help">Usually the same repo; point it at a shared tracker repo if you keep issues elsewhere.</div></div></div>'
        + '<div class="row"><label class="k">Labels</label><div class="v"><input type="text" data-f="src.labels" data-k="'+k+'" value="'+esc((src.labels||[]).join(', '))+'" placeholder="any label"><div class="help">Comma-separated; only issues with all of these labels.</div></div></div>'
        + '<div class="row"><label class="k">Assignee</label><div class="v"><input type="text" data-f="src.assignee" data-k="'+k+'" value="'+esc(src.assignee||'')+'" placeholder="anyone (or @me)"></div></div>';
    } else if(kind==='project'){
      const fields = ui.fields[k];
      const url = src.url || (src.owner&&src.number?('https://github.com/'+(src.ownerType==='org'?'orgs':'users')+'/'+src.owner+'/projects/'+src.number):'');
      h += '<div class="row"><label class="k">Project URL</label><div class="v"><div style="display:flex;gap:6px;max-width:520px"><input type="text" data-f="src.url" data-k="'+k+'" value="'+esc(url)+'" placeholder="https://github.com/users/you/projects/1">'
        + '<button class="secondary" data-act="loadFields" data-k="'+k+'"'+(busy(k+':fields')?' disabled':'')+'>'+ico(busy(k+':fields')?'loading':'refresh',busy(k+':fields')?'spin':'')+'Load columns</button></div>'
        + '<div class="help">Paste the board’s URL, then load its columns.</div></div></div>';
      if(fields && fields.length){
        const sf = src.statusField || (fields.find(x=>/status/i.test(x.name))||fields[0]).name;
        const opts = (fields.find(x=>x.name===sf)||{options:[]}).options||[];
        h += '<div class="row"><label class="k">Status field</label><div class="v"><select data-f="src.statusField" data-k="'+k+'">'+fields.map(x=>'<option'+(x.name===sf?' selected':'')+'>'+esc(x.name)+'</option>').join('')+'</select></div></div>'
          + '<div class="row"><label class="k">Offer columns</label><div class="v">'+opts.map(o=>'<label class="chk"><input type="checkbox" data-f="src.offer" data-k="'+k+'" value="'+esc(o)+'"'+((src.offer||[]).includes(o)?' checked':'')+'>'+esc(o)+'</label>').join('')
          + '<div class="help">Only items in these columns appear in New Session (none checked = all).</div></div></div>'
          + '<div class="row"><label class="k">On session start</label><div class="v"><select data-f="src.onStart" data-k="'+k+'"><option value="">Leave the card where it is</option>'
          + opts.map(o=>'<option'+(src.onStart===o?' selected':'')+'>'+esc(o)+'</option>').join('')+'</select><div class="help">Move the card to this column when a session starts on it (needs the project scope).</div></div></div>';
      } else if(fields){ h += '<div class="note warn">'+ico('warning')+'<div>This project has no single-select fields to use as columns.</div></div>'; }
    }
    const cfg=D.config||{}, sr=ui.results['set:'+r.slug];
    h = '<div class="row"><label class="k">Base branch</label><div class="v"><input type="text" data-act="baseSet" data-slug="'+esc(r.slug)+'" value="'+esc((cfg.bases||{})[r.slug]||'')+'" placeholder="'+esc(r.default_branch||'the remote’s default')+'"><div class="help">New worktrees start from it and reviews compare with it.</div></div></div>'
      + '<div class="row"><label class="k">Sidebar board</label><div class="v"><input type="text" data-act="boardSet" data-slug="'+esc(r.slug)+'" value="'+esc((cfg.boards||{})[r.slug]||'')+'" placeholder="project:owner/12, or todo, doing, done"><div class="help">Groups this repo’s worktrees in the sidebar by a GitHub project’s Status, or by columns of your own. Saved when you leave the field.</div>'
      + (sr?'<div class="note err">'+ico('error')+'<div>'+sr.html+'</div></div>':'')+'</div></div>' + h;
    const res = ui.results[k];
    if(res) h += '<div class="note '+(res.ok?'ok':'err')+'">'+ico(res.ok?'pass':'error')+'<div>'+res.html+'</div></div>';
    h += '<div style="display:flex;gap:6px;margin-top:6px">'
      + '<button class="primary" data-act="saveGh" data-k="'+k+'" data-slug="'+esc(r.slug)+'"'+(busy(k+':save')?' disabled':'')+'>'+ico('save')+'Save</button>'
      + (kind!=='none'?'<button class="secondary" data-act="testGh" data-k="'+k+'" data-slug="'+esc(r.slug)+'"'+(busy(k+':test')?' disabled':'')+'>'+ico(busy(k+':test')?'loading':'beaker',busy(k+':test')?'spin':'')+'Save &amp; test</button>':'')
      + '</div>';
    return h;
  }
  function reposDirCard(){
    const c=D.config||{}, dir=c.reposDir||'';
    const n=(Array.isArray(D.repos)?D.repos:[]).filter(r=>r.kind==='folder').length;
    return '<div class="card"><div class="hd"><div class="ico">'+ico('folder-library')+'</div><div class="main"><div class="name">Repos folder'
      +(dir?(c.reposDirOk?'<span class="chip ok">'+n+' repo'+(n===1?'':'s')+' found</span>':'<span class="chip warn">folder missing</span>'):'')+'</div>'
      +'<div class="sub'+(dir?' mono':'')+'">'+(dir?esc(dir):'Optional — point at the folder where you keep your git clones, and each clone becomes a repo here (no cloning or registering).')+'</div></div>'
      +'<div class="acts"><button class="secondary" data-act="reposDirPick">'+ico('folder-opened')+(dir?'Change…':'Choose folder…')+'</button>'
      +((Array.isArray(D.platforms)?D.platforms:[]).some(p=>p.kind==='wsl')?'<button class="secondary" title="A folder inside a WSL distro. Its repos run in that distro." data-act="reposDirPickWsl">'+ico('terminal-linux')+'WSL folder…</button>':'')
      +(dir?'<button class="icon" title="Stop using a repos folder" data-act="reposDirClear">'+ico('close')+'</button>':'')+'</div></div>'
      +(dir?'<div class="body help" style="margin:0">Worktrees are cut straight off those clones. Clones one level down (e.g. <span class="mono">work/api</span>) count too; a name registered below wins over a clone with the same name.'+(/^[\\\\/]{2}wsl/i.test(dir)?' This folder is inside WSL, so its worktrees and sessions run in that distro.':'')+'</div>':'')
      +'</div>';
  }
  function addRepoCard(){
    const k='repo:+', m=ui.addMode, f=ui.forms[k]||(ui.forms[k]={});
    const log=ui.logs[k]?'<div class="log">'+esc(ui.logs[k].join('\\n'))+'</div>':'';
    const res=ui.results[k];
    return '<div class="card"><div class="hd"><div class="ico">'+ico('add')+'</div><div class="main"><div class="name">Add a repository</div>'
      + '<div class="sub">Clone it once as a bare repo; every worktree shares that clone.</div></div></div><div class="body">'
      + '<div class="row"><label class="k">Source</label><div class="v"><div class="seg">'
      + '<button data-act="addMode" data-v="clone" class="'+(m==='clone'?'on':'')+'">Clone from URL</button><button data-act="addMode" data-v="local" class="'+(m==='local'?'on':'')+'">New local repo</button></div>'
      + '<div class="help">'+(m==='clone'?'Any git URL your git can authenticate to.':'An empty repo on <span class="mono">main</span> with no remote — add GitHub later.')+'</div></div></div>'
      + (m==='clone'?'<div class="row"><label class="k">Git URL</label><div class="v"><input type="text" id="addUrl" value="'+esc(f.url||'')+'" placeholder="https://github.com/owner/repo"></div></div>':'')
      + '<div class="row"><label class="k">Short name</label><div class="v"><input type="text" id="addSlug" value="'+esc(f.slug||'')+'" placeholder="e.g. app"><div class="help">Used in worktree paths and on the roster. Letters, digits, - and _.</div></div></div>'
      + (res?'<div class="note '+(res.ok?'ok':'err')+'">'+ico(res.ok?'pass':'error')+'<div>'+res.html+'</div></div>':'')
      + '<button class="primary" data-act="repoAdd"'+(busy(k)?' disabled':'')+'>'+ico(busy(k)?'loading':'cloud-download',busy(k)?'spin':'')+(m==='clone'?'Clone':'Create')+'</button>'
      + log + '</div></div>';
  }

  // ---------- Guardrails ----------
  function grForm(key, g){
    return ui.forms[key] || (ui.forms[key] = { enabled:!!g.enabled, preflight:(g.preflight||[]).join('\\n'), requireClean:g.requireClean!==false,
      requirePushed:g.requirePushed!==false, blockPush:(g.blockPush||[]).join(', ') });
  }
  function grValue(f){
    return { enabled:!!f.enabled, preflight:f.preflight.split('\\n').map(s=>s.trim()).filter(Boolean), requireClean:!!f.requireClean,
      requirePushed:!!f.requirePushed, blockPush:f.blockPush.split(',').map(s=>s.trim()).filter(Boolean) };
  }
  function grBody(key, slug){
    const f=ui.forms[key], res=ui.results[key];
    return '<label class="toggle"><input type="checkbox" data-gr="enabled" data-k="'+key+'"'+(f.enabled?' checked':'')+'> Enforce guardrails</label>'
      + '<div style="margin-top:12px'+(f.enabled?'':';opacity:.55')+'">'
      + '<div class="row"><label class="k">Preflight commands</label><div class="v"><textarea data-gr="preflight" data-k="'+key+'" rows="3" spellcheck="false" placeholder="go build ./...&#10;go test ./...">'+esc(f.preflight)+'</textarea>'
      + '<div class="help">One per line, run in the worktree with bash (Git Bash on Windows). All must succeed. The pass is stamped on the commit, so a new commit needs a new pass.</div></div></div>'
      + '<div class="row"><label class="k">Before PR-ready</label><div class="v"><label class="chk"><input type="checkbox" data-gr="requireClean" data-k="'+key+'"'+(f.requireClean?' checked':'')+'>No uncommitted changes</label>'
      + '<label class="chk"><input type="checkbox" data-gr="requirePushed" data-k="'+key+'"'+(f.requirePushed?' checked':'')+'>Branch pushed to its upstream</label></div></div>'
      + '<div class="row"><label class="k">Never push</label><div class="v"><input type="text" data-gr="blockPush" data-k="'+key+'" value="'+esc(f.blockPush)+'" placeholder="main, release/*, planning">'
      + '<div class="help">Branch names (<span class="mono">*</span> wildcards) a push is refused for — the agent’s, yours, or a tool’s.</div></div></div></div>'
      + (res?'<div class="note '+(res.ok?'ok':'err')+'">'+ico(res.ok?'pass':'error')+'<div>'+res.html+'</div></div>':'')
      + '<div style="display:flex;gap:6px;margin-top:6px"><button class="primary" data-act="grSave" data-k="'+key+'" data-slug="'+esc(slug)+'">'+ico('save')+'Save</button>'
      + (slug!=='*'?'<button class="secondary" data-act="grReset" data-k="'+key+'" data-slug="'+esc(slug)+'">'+ico('discard')+'Use the defaults</button>':'')+'</div>';
  }
  function grSummary(g){
    if(!g.enabled) return 'off';
    const bits=[]; if((g.preflight||[]).length) bits.push((g.preflight||[]).length+' check'+((g.preflight||[]).length===1?'':'s'));
    if(g.requireClean) bits.push('clean'); if(g.requirePushed) bits.push('pushed'); if((g.blockPush||[]).length) bits.push('blocks '+g.blockPush.join(', '));
    return bits.join(' · ')||'on';
  }
  function guardrailsSection(){
    const def=(D.config&&D.config.guardrails)||{};
    const dk='gr:*'; grForm(dk, def);
    let h='<div class="card"><div class="hd"><div class="ico">'+ico('shield')+'</div><div class="main"><div class="name">Defaults for every repo'
      + (def.enabled?'<span class="chip ok">on</span>':'<span class="chip">off</span>')+'</div><div class="sub">'+esc(grSummary(def))+'</div></div>'
      + '<div class="acts"><button class="icon" data-act="toggle" data-k="'+dk+'">'+ico(ui.open[dk]?'chevron-up':'chevron-down')+'</button></div></div>'
      + (ui.open[dk]?'<div class="body">'+grBody(dk,'*')+'</div>':'')+'</div>';
    const card=r=>{
      const g=r.guardrails||{}, k='gr:'+r.slug, own=g.source==='repo';
      grForm(k, g);
      return '<div class="card"><div class="hd"><div class="ico">'+ico('repo')+'</div><div class="main"><div class="name">'+esc(r.slug)
        + (own?'<span class="chip role">own rules</span>':'<span class="chip">defaults</span>')+(g.enabled?'<span class="chip ok">on</span>':'')+'</div>'
        + '<div class="sub">'+esc(grSummary(g))+'</div></div>'
        + '<div class="acts"><button class="icon" title="'+(own?'Edit':'Give it its own rules')+'" data-act="toggle" data-k="'+k+'">'+ico(ui.open[k]?'chevron-up':'chevron-down')+'</button></div></div>'
        + (ui.open[k]?'<div class="body">'+(own?'':'<div class="help" style="margin:0 0 10px">Saving here gives '+esc(r.slug)+' its own rules instead of the defaults.</div>')+grBody(k,r.slug)+'</div>':'')+'</div>';
    };
    h+=foldRepos('guardrails', Array.isArray(D.repos)?D.repos:[], r=>(r.guardrails||{}).source==='repo'||r.worktrees, card, 'gr:');
    return h;
  }

  // ---------- Customizations ----------
  function chips(list, icon, kind, a){ return list.length?list.map(x=>'<button class="chip open" title="Open '+esc(x)+'" data-act="customShow" data-kind="'+kind+'" data-name="'+esc(x)+'"'+a+'>'+ico(icon)+esc(x)+'</button>').join(' '):'<span class="muted">none</span>'; }
  function la(repo, os){ return (repo?' data-repo="'+esc(repo)+'"':'')+(os?' data-platform="'+esc(os)+'"':''); }
  function kindRow(label, kind, list, icon, help, a){
    return '<div class="row"><label class="k">'+label+'</label><div class="v">'+chips(list||[],icon,kind,a)+' <a data-act="customNew" data-kind="'+kind+'"'+a+'>'+ico('add')+' New</a>'
      + '<div class="help">'+help+'</div></div></div>';
  }
  function editRow(label, file, has, addTxt, help, a){
    return '<div class="row"><label class="k">'+label+'</label><div class="v"><a data-act="customEdit" data-file="'+file+'"'+a+'>'+ico(has?'edit':'add')+' '+(has?'Edit':addTxt)+'</a>'
      + '<div class="help">'+help+'</div></div></div>';
  }
  function layerCard(title, sub, info, repo, os){
    const a=la(repo,os), c=D.custom||{}, off=info.disabled||[];
    const builtin=((c.builtin||{}).skills||[]).map(n=>'skills/'+n).filter(i=>!off.includes(i));
    return '<div class="card"><div class="hd"><div class="ico">'+ico(os?'device-desktop':repo?'repo':'globe')+'</div><div class="main"><div class="name">'+esc(title)+'</div><div class="sub">'+sub+'</div></div>'
      + '<div class="acts"><button class="icon" title="Open the folder" data-act="customOpen"'+a+'>'+ico('folder-opened')+'</button></div></div><div class="body">'
      + kindRow('Skills','skill',info.skills,'symbol-event','Folders with a <span class="mono">SKILL.md</span>, for Claude (<span class="mono">.claude/skills</span>) and Codex (<span class="mono">.agents/skills</span>). Call one with <span class="mono">/name</span> in Claude and <span class="mono">$name</span> in Codex. The same name as a built-in skill replaces it.',a)
      + kindRow('Subagents','agent',info.agents,'hubot','<span class="mono">agents/&lt;name&gt;.md</span> go to <span class="mono">.claude/agents</span>.',a)
      + kindRow('Commands','command',info.commands,'terminal','<span class="mono">commands/&lt;name&gt;.md</span> become slash commands in <span class="mono">.claude/commands</span>, and skills in Codex (<span class="mono">$name</span>).',a)
      + kindRow('Rules','rule',info.rules,'law','<span class="mono">rules/&lt;name&gt;.md</span> go to <span class="mono">.claude/rules</span> (optionally scoped by <span class="mono">paths</span>). Codex is told to read them.',a)
      + '<div class="row"><label class="k">Tools</label><div class="v">'+chips(info.tools||[],'tools','tool',a)
      + '<div class="help">Files in <span class="mono">tools/</span> are on PATH in the session and its shell, e.g. a build or db script.</div></div></div>'
      + editRow('CLAUDE.md','CLAUDE.md',info.claudeMd,'Add instructions','Appended to each worktree’s CLAUDE.md as its own section, kept in sync.',a)
      + editRow('AGENTS.md','AGENTS.md',info.agentsMd,'Add Codex instructions','For Codex: written to <span class="mono">AGENTS.override.md</span> with the repo’s own AGENTS.md and a pointer to CLAUDE.md.',a)
      + editRow('Claude hooks','hooks.json',info.hooks,'Add hooks','A <span class="mono">{"hooks": {…}}</span> fragment merged into each worktree’s <span class="mono">.claude/settings.json</span>; <span class="mono">__DEV__</span> becomes the dev root.',a)
      + '<div class="row"><label class="k">Disabled</label><div class="v">'
      + (off.length?off.map(i=>'<span class="chip">'+ico('circle-slash')+esc(i)+' <a title="Enable again" data-act="customToggle" data-on="1" data-item="'+esc(i)+'"'+a+'>'+ico('close')+'</a></span>').join(' '):'<span class="muted">none</span>')
      + (builtin.length?' <select data-act="customDisable"'+a+'><option value="">Disable a built-in…</option>'+builtin.map(i=>'<option>'+esc(i)+'</option>').join('')+'</select>':'')
      + '<div class="help">Items this scope should not get, e.g. a shipped skill.</div></div></div>'
      + (repo&&!os?'<div class="row"><label class="k">Env files</label><div class="v">'+(info.env?info.env+' item(s)':'<span class="muted">none</span>')+'<div class="help">Files in <span class="mono">env/</span> are copied into new worktrees when absent (e.g. <span class="mono">.env</span>).</div></div></div>':'')
      + '</div></div>';
  }
  function platformCards(platforms, repo){
    const c=D.custom||{}, have=Object.keys(platforms||{}), all=c.platforms_all||['windows','wsl','linux','mac'];
    let h='';
    for(const os of have) h+=layerCard((repo?repo+' on ':'Every repo on ')+os, 'Only on '+esc(os)+(os===c.platform?' (this machine)':'')+', on top of '+(repo?esc(repo):'every repo')+'.', platforms[os], repo, os);
    const rest=all.filter(o=>!have.includes(o));
    if(rest.length) h+='<div class="row" style="margin:-4px 0 12px"><label class="k"></label><div class="v"><select data-act="customAddPlatform"'+la(repo,null)+'><option value="">Add for a platform'+(repo?' ('+esc(repo)+')':'')+'…</option>'
      + rest.map(o=>'<option value="'+o+'">'+o+(o===c.platform?' (this machine)':'')+'</option>').join('')+'</select></div></div>';
    return h;
  }
  function customSection(){
    const c=D.custom||{}, repos=(Array.isArray(D.repos)?D.repos:[]).map(r=>r.slug), have=Object.keys(c.repos||{});
    let h='<div style="display:flex;gap:6px;margin-bottom:10px"><button class="secondary" data-act="customApply"'+(busy('custom:apply')?' disabled':'')+'>'
      + ico(busy('custom:apply')?'loading':'sync',busy('custom:apply')?'spin':'')+'Apply to open worktrees</button>'
      + '<span class="help" style="margin:4px 0 0">New sessions pick changes up automatically. Layers stack built-in, every repo, platform, repo, repo on a platform; a later item with the same name wins.</span></div>';
    h+=layerCard('Every repo','Applies to all worktrees.', c.global||{}, null, null);
    h+=platformCards(c.platforms, null);
    for(const slug of have){ h+=layerCard(slug,'Only '+esc(slug)+' worktrees, on top of the above.', c.repos[slug], slug, null); h+=platformCards(c.repos[slug].platforms, slug); }
    const rest=repos.filter(s=>!have.includes(s));
    if(rest.length) h+='<div class="row" style="margin-top:6px"><label class="k">Add for a repo</label><div class="v"><select data-act="customAddRepo"><option value="">Choose a repo…</option>'
      + rest.map(s=>'<option>'+esc(s)+'</option>').join('')+'</select><div class="help">e.g. a <span class="mono">/proto</span> skill and a <span class="mono">build</span> tool that only make sense in one repo.</div></div></div>';
    return h;
  }

  // ---------- Accounts ----------
  function usageFor(a,peer){ const k=a.provider==='codex'?'codex:'+a.name:a.name;
    const from=peer?((D.peers||[]).find(p=>p.name===peer)||{}).accounts:D.usage; return (from||[]).find(u=>u.name===k)||null; }
  const loginKey=(p,n,peer)=>(peer?peer+'/':'')+p+':'+n;
  const sideIco=t=>ico(t==='WSL'?'terminal-linux':t==='Windows'?'window':'device-desktop');
  function bar(l,v){ const p=typeof v==='number'?Math.round(v):null; return '<span class="bar">'+l+'<span class="track"><span class="fill" style="display:block;width:'+(p||0)+'%;background:'+col(p||0)+'"></span></span>'+(p==null?'--':p+'%')+'</span>'; }
  const ROLE_LABEL={dev:'Sessions',review:'Reviews',assistant:'Assistant'};
  // one account name; a line per side when others are linked
  function accountCard(c){
    const many=c.sides.length>1, mails=[...new Set(c.sides.map(s=>s.account&&s.account.logged_in&&s.account.email).filter(Boolean))];
    const line=s=>{
      const a=s.account||{provider:c.provider,name:c.name}, u=usageFor(a,s.peer), data=' data-p="'+c.provider+'" data-n="'+esc(c.name)+'" data-peer="'+esc(s.peer)+'" data-dir="'+esc(a.dir||'')+'"';
      const roles=(a.roles||[]).map(r=>'<span class="chip role" title="Default for '+ROLE_LABEL[r].toLowerCase()+(many?' on '+esc(s.text):'')+'">'+ROLE_LABEL[r]+'</span>').join('');
      const status=a.logged_in?'<span class="chip ok">'+ico('pass')+'logged in</span>':'<span class="chip warn">'+ico('circle-slash')+'not logged in</span>';
      const chips=status+(a.plan?'<span class="chip">'+esc(a.plan)+'</span>':'')+roles;
      return '<div class="hd'+(many?' side':'')+'">'
        + '<div class="ico"'+(many?' title="'+esc(s.text)+'"':'')+'>'+(many?sideIco(s.text):esc((c.name==='default'?(a.email||'d'):c.name).slice(0,1).toUpperCase()))+'</div>'
        + '<div class="main"><div class="name"><span>'+esc(many?s.text:c.name)+'</span>'+chips+'</div>'
        + '<div class="sub">'+esc(a.email||(a.logged_in?'':many&&mails.length?'Sign in to use it for sessions on '+s.text:'Log in to use this account'))+(a.dir?' <span class="mono muted">· '+esc(a.dir)+'</span>':'')+'</div>'
        + (u&&a.logged_in?'<div class="bars">'+bar('5h',u.five_hour&&u.five_hour.used)+bar('7d',u.seven_day&&u.seven_day.used)+'</div>':'')
        + '</div><div class="acts">'
        + '<button class="'+(many&&!a.logged_in&&mails.length?'primary':'secondary')+'" data-act="accountLogin"'+data+(c.provider==='codex'&&!s.codex?' disabled title="Install the Codex CLI'+(many?' on '+esc(s.text):'')+' first"':'')+'>'+ico('sign-in')+(a.logged_in?'Re-login':many?'Sign in on '+esc(s.text):'Log in')+'</button>'
        + (c.name!=='default'&&s.account?'<button class="icon danger" title="Remove account'+(many?' from '+esc(s.text):'')+'" data-act="accountRm"'+data+'>'+ico('trash')+'</button>':'')
        + '</div></div>'+signInBox(a,s,mails);
    };
    return '<div class="card">'+(many?'<div class="hd"><div class="ico">'+esc((c.name==='default'?(mails[0]||'d'):c.name).slice(0,1).toUpperCase())+'</div><div class="main"><div class="name"><span>'+esc(c.name)+'</span></div>'
      + (mails.length>1?'<div class="sub">A different login on each side. Sessions use the one of the side they run on.</div>':'')+'</div></div>':'')
      + c.sides.map(line).join('')+'</div>';
  }
  // signing in: the link to open anywhere, then the code it gives back
  function signInBox(a,side,mails){
    const k=loginKey(a.provider,a.name,side.peer), other=mails.filter(m=>m!==a.email), s=ui.logins[k]; if(!s) return '';
    const btn=(act,icon,text,cls,dis)=>'<button class="'+cls+'" data-act="'+act+'" data-k="'+esc(k)+'"'+(dis?' disabled':'')+'>'+ico(icon,icon==='loading'?'spin':'')+text+'</button>';
    const cancel=btn('loginCancel','close','Cancel','secondary');
    if(s.state==='done') return '<div class="body"><div class="note ok">'+ico('pass')+'<div>Signed in.</div></div></div>';
    if(s.state==='failed') return '<div class="body"><div class="note err">'+ico('error')+'<div>'+esc(s.error)+'</div></div><div style="display:flex;gap:6px">'+btn('loginRetry','refresh','Get a new link','primary')+cancel+'</div></div>';
    if(!s.url) return '<div class="body"><div class="help" style="margin:0 0 8px">'+ico('loading','spin')+' Getting a sign-in link…</div>'+cancel+'</div>';
    const places=[{id:'default',label:'Default browser'}].concat(s.places||[]), checking=s.state==='checking';
    const where=places.some(p=>p.id===ui.loginPlace)?ui.loginPlace:'default';
    let h='<div class="body"><div class="row"><label class="k">1. Open the link</label><div class="v">'
      +'<div style="display:flex;gap:6px;flex-wrap:wrap"><select data-act="loginPlace" style="width:auto;flex:1;min-width:180px">'+places.map(p=>'<option value="'+esc(p.id)+'"'+(p.id===where?' selected':'')+'>'+esc(p.label)+'</option>').join('')+'</select>'
      +btn('loginOpen','link-external','Open','primary')+btn('loginCopy',s.copied?'check':'copy',s.copied?'Copied':'Copy link','secondary')+'</div>'
      +'<div class="help">'+(!a.logged_in&&other.length===1?'Sign in there as <b>'+esc(other[0])+'</b> to have the same account on both sides':'Sign in there as the account you want for “'+esc(a.name)+'”'+(D.sides&&D.sides.length?' on '+esc(side.text):''))+'. The link works in any browser, on any device.</div></div></div>';
    if(a.provider==='codex') h+='<div class="row"><label class="k">2. Enter this code there</label><div class="v"><span class="mono" style="font-size:18px;user-select:all">'+esc(s.code)+'</span>'
      +'<div class="help">'+ico('loading','spin')+' Codex works the other way round: type this code into the page. This finishes by itself.</div></div></div>'+cancel;
    else h+='<div class="row"><label class="k">2. Paste the code</label><div class="v"><input type="text" id="loginCode:'+esc(k)+'" data-login="'+esc(k)+'" value="'+esc(s.input||'')+'" placeholder="The code shown after you sign in" autocomplete="off" spellcheck="false"'+(checking?' disabled':'')+'>'
      +(s.error?'<div class="note err">'+ico('error')+'<div>'+esc(s.error)+'</div></div>':'')+'</div></div>'
      +'<div style="display:flex;gap:6px">'+btn('loginSend',checking?'loading':'sign-in',checking?'Signing in…':'Sign in','primary',checking)+cancel+'</div>';
    return h+'</div>';
  }
  function sendCode(k){ const s=ui.logins[k]; if(s&&(s.input||'').trim()&&s.state==='ready') send({op:'loginCode', key:k, code:s.input}); }
  function codexNote(){
    const at=D.codexMissing||[], names=at.join(' and '), failed=(ui.codex||[]).filter(r=>r.error);
    if(D.codexBusy) return '<div class="note">'+ico('loading','spin')+'<div>Installing the Codex CLI on '+esc(names)+'… This can take a minute.</div></div>';
    return failed.map(r=>'<div class="note err">'+ico('error')+'<div>Couldn’t install Codex on '+esc(r.text)+': '+esc(r.error)+'</div></div>').join('')
      + (at.length?'<div class="note warn">'+ico('info')+'<div>The Codex CLI isn’t installed on '+esc(names)+'. <a data-act="installCodex">'+(failed.length?'Try again':at.length>1?'Install it on '+(at.length>2?'all of them':'both'):'Install it')+'</a> (npm i -g @openai/codex)'+(D.env.codex?'.':', then log in below. Then pick a Codex account in New Session.')+'</div></div>':'');
  }
  function accountsSection(){
    const cards=D.accountCards||[], claude=cards.filter(a=>a.provider==='claude'), codex=cards.filter(a=>a.provider==='codex'), linked=D.sides||[];
    const f=ui.forms['acct:+']||(ui.forms['acct:+']={provider:'claude'});
    let h='<h3>'+ico('sparkle')+' Claude</h3>'+claude.map(accountCard).join('');
    h+='<h3>'+ico('symbol-misc')+' Codex</h3>';
    h+=codexNote();
    h+=codex.map(accountCard).join('');
    h+=linked.filter(s=>s.error).map(s=>'<div class="note err">'+ico('error')+'<div>Couldn’t read the accounts on '+esc(s.text)+': '+esc(s.error)+'</div></div>').join('');
    const at=f.at||'all', on=(v,t)=>'<button data-act="acctAt" data-v="'+esc(v)+'" class="'+(at===v?'on':'')+'">'+esc(t)+'</button>';
    h+='<div class="card"><div class="hd"><div class="ico">'+ico('person-add')+'</div><div class="main"><div class="name">Add an account</div>'
      +'<div class="sub">Each account is its own login with separate usage and billing.</div></div></div><div class="body">'
      +'<div class="row"><label class="k">Provider</label><div class="v"><div class="seg">'
      +'<button data-act="acctProv" data-v="claude" class="'+(f.provider==='claude'?'on':'')+'">Claude</button><button data-act="acctProv" data-v="codex" class="'+(f.provider==='codex'?'on':'')+'">Codex</button></div></div></div>'
      +'<div class="row"><label class="k">Name</label><div class="v"><input type="text" id="acctName" value="'+esc(f.name||'')+'" placeholder="e.g. work"><div class="help">A label for this login. You’ll sign in right after it’s created.</div></div></div>'
      +(linked.length?'<div class="row"><label class="k">Where</label><div class="v"><div class="seg">'+on('all',linked.length>1?'Everywhere':'Both')+on('',D.here)+linked.map(s=>on(s.peer,s.text)).join('')+'</div><div class="help">Each side has its own sign-in, so “'+(linked.length>1?'Everywhere':'Both')+'” asks you once per side.</div></div></div>':'')
      +(ui.results['acct:+']?'<div class="note '+(ui.results['acct:+'].ok?'ok':'err')+'">'+ico(ui.results['acct:+'].ok?'pass':'error')+'<div>'+ui.results['acct:+'].html+'</div></div>':'')
      +'<button class="primary" data-act="accountAdd"'+(f.provider==='codex'&&(D.codexMissing||[]).length?' disabled title="Install the Codex CLI first"':'')+'>'+ico('add')+'Add &amp; log in</button></div></div>';
    return h;
  }

  // ---------- Defaults ----------
  function defaultsSection(){
    const own=(Array.isArray(D.accounts)?D.accounts:[]), linked=(D.sides||[]).filter(s=>!s.error);
    return (linked.length?'<h3>'+sideIco(D.here)+' '+esc(D.here)+'</h3>':'')+roleRows(own,'')+linked.map(s=>'<h3>'+sideIco(s.text)+' '+esc(s.text)+'</h3>'+roleRows(s.accounts,s.peer)).join('')+reviewOwners(own);
  }
  function roleRows(accts,peer){
    const cur=r=>{ const a=accts.find(x=>(x.roles||[]).includes(r)); return a?a.provider+':'+a.name:'claude:default'; };
    const sel=(role,label,help,allowCodex)=>'<div class="row"><label class="k">'+label+'</label><div class="v"><select data-act="role" data-peer="'+esc(peer)+'" data-role="'+role+'">'
      + accts.map(a=>{ const v=a.provider+':'+a.name; const dis=(a.provider==='codex'&&!allowCodex)||(!a.logged_in&&v!==cur(role));
          return '<option value="'+esc(v)+'"'+(v===cur(role)?' selected':'')+(dis?' disabled':'')+'>'+(a.provider==='codex'?'Codex':'Claude')+' · '+esc(a.name)+(a.email?' ('+esc(a.email)+')':'')+(a.logged_in?'':' — not logged in')+'</option>'; }).join('')
      + '</select><div class="help">'+help+'</div></div></div>';
    return sel('dev','New sessions','The login new agent sessions run under — Claude or Codex (you can still pick another per session).',true)
      + sel('review','Reviews','The reviewer and skeptic bill here.',false)
      + sel('assistant','Assistant','The fleet assistant session.',false);
  }
  function repoOwner(url){ const m=String(url||'').match(/^(?:[a-z+]+:\\/\\/[^\\/]+\\/|[^\\/:]+:)([^\\/]+)\\/./); return m?m[1]:''; }
  // whose code goes to which login: a repo's reviews follow the owner in its remote URL
  function reviewOwners(accts){
    const rules=(D.config||{}).reviewAccounts||{};
    const byName={}; Object.keys(rules).concat((Array.isArray(D.repos)?D.repos:[]).map(r=>repoOwner(r.url)).filter(Boolean)).forEach(o=>{ byName[o.toLowerCase()]=byName[o.toLowerCase()]||o; });
    const owners=Object.values(byName).sort();
    if(!owners.length) return '';
    return '<h3>'+ico('eye')+' Reviews by repo owner</h3><div class="help">Keeps one owner’s code away from another login. Once any owner is set, a repo without a known owner is reviewed on the default login.</div>'
      + owners.map(o=>{ const key=Object.keys(rules).find(k=>k.toLowerCase()===o.toLowerCase()), cur=key?rules[key]:'';
        return '<div class="row"><label class="k mono">'+esc(o)+'</label><div class="v"><select data-act="reviewFor" data-owner="'+esc(key||o)+'"><option value="">The Reviews login above</option>'
          + accts.filter(a=>a.provider==='claude').map(a=>'<option value="'+esc(a.name)+'"'+(a.name===cur?' selected':'')+(a.logged_in?'':' disabled')+'>'+esc(a.name)+(a.email?' ('+esc(a.email)+')':'')+'</option>').join('')
          + '</select></div></div>'; }).join('');
  }

  // ---------- Migrate ----------
  function migrateSection(){
    const s=D.installs||{}, res=ui.results.migrate, b=busy('migrate');
    if(s.error) return '<div class="note err">'+ico('error')+'<div>'+esc(s.error)+'</div></div>';
    const card=(i,linked)=>'<div class="card"><div class="hd"><div class="ico">'+ico('history')+'</div><div class="main"><div class="name mono">'+esc(i.path)+(linked?'<span class="chip ok">'+ico('pass')+'migrated</span>':'')+'</div>'
      + '<div class="sub">'+i.active+' active, '+i.archived+' archived · '+Object.entries(i.repos||{}).map(([r,n])=>esc(r)+' '+n).join(' · ')+'</div></div><div class="acts">'
      + (linked?'<button class="secondary" data-act="migrateUnlink" data-dir="'+esc(i.path)+'"'+(b?' disabled':'')+'>Undo</button>'
               :'<button class="primary" data-act="migrateLink" data-dir="'+esc(i.path)+'"'+(b?' disabled':'')+'>'+ico(b?'loading':'arrow-right',b?'spin':'')+'Migrate</button>')+'</div></div></div>';
    return (s.linked||[]).map(i=>card(i,true)).join('')+(s.found||[]).map(i=>card(i,false)).join('')
      + (res?'<div class="note '+(res.ok?'ok':'err')+'">'+ico(res.ok?'pass':'error')+'<div>'+res.html+'</div></div>':'')
      + '<button class="secondary" data-act="migratePick"'+(b?' disabled':'')+'>'+ico('folder-opened')+'Choose another folder…</button>'
      + '<div class="help">Worktrees stay in the folder they are in, because Claude files each conversation under it; they open here with their history, notes and ticket, and archived ones are under “Reopen Archived Worktree…”. Boards, base branches and the repos folder come along if you haven’t set your own. The other install keeps working: close a session there before opening it here.</div>';
  }

  // ---------- Platforms ----------
  const HOST=D=>D&&D.os!=='win32'?'Linux':'Windows';
  function platformLabel(p){ return p.kind==='wsl'?'WSL · '+p.distro:p.kind==='linux'?'Linux':'Windows'; }
  function platformOptions(cur, first){
    const list=Array.isArray(D.platforms)?D.platforms:[];
    const opts=(first?[first]:[]).concat(list.map(p=>[p.id, platformLabel(p)+(p.ok?'':' — not ready')]));
    if(cur && !opts.some(o=>o[0]===cur)) opts.push([cur, cur+' — not detected']);
    return opts.map(([v,l])=>'<option value="'+esc(v)+'"'+(v===cur?' selected':'')+'>'+esc(l)+'</option>').join('');
  }
  function platformsSection(){
    const list=Array.isArray(D.platforms)?D.platforms:[];
    const pc=D.platformConfig||{}, global=pc.default_platform||HOST(D).toLowerCase(), own=pc.repos||{};
    const repos=Array.isArray(D.repos)?D.repos:[];
    const status=list.map(p=>'<div class="row"><label class="k">'+ico(p.kind==='wsl'?'terminal-linux':'window')+esc(platformLabel(p))+'</label><div class="v">'
      + (p.ok?'<span class="chip ok">'+ico('pass')+'ready</span>':'<span class="chip warn">'+ico('warning')+'not ready</span>')
      + (p.default_user?' <span class="muted">as '+esc(p.default_user)+'</span>':'')
      + ' <span class="muted">'+['git','claude','codex'].map(t=>(p.tools&&p.tools[t]?'✓ ':'✗ ')+t).join(' · ')+'</span>'
      + ((p.hints||[]).length?'<div class="help">'+p.hints.map(esc).join('<br>')+'</div>':'')+'</div></div>').join('');
    return '<div class="card"><div class="hd"><div class="ico">'+ico('vm')+'</div><div class="main"><div class="name">Detected</div>'
      + '<div class="sub">From <span class="mono">wtd platforms</span>: '+(HOST(D)==='Linux'?'this machine':'Windows plus each WSL distro')+', with the tools a session needs inside it.</div></div><div class="acts">'
      + '<button class="icon" title="Detect again" data-act="platformsRefresh">'+ico('refresh')+'</button></div></div>'
      + '<div class="body">'+(list.length?status:'<div class="empty">Couldn’t detect platforms.</div>')+'</div></div>'
      + '<div class="card"><div class="hd"><div class="ico">'+ico('settings')+'</div><div class="main"><div class="name">Defaults for new worktrees</div>'
      + '<div class="sub">New Session preselects: the repo’s default, else the global default, else '+HOST(D)+'. An existing worktree keeps its platform.</div></div></div><div class="body">'
      + '<div class="row"><label class="k">Global default</label><div class="v"><select data-act="platformSet">'+platformOptions(global)+'</select></div></div>'
      + foldRepos('platforms', repos, r=>own[r.slug]||r.worktrees, r=>'<div class="row"><label class="k mono">'+esc(r.slug)+'</label><div class="v"><select data-act="platformSet" data-repo="'+esc(r.slug)+'">'
          + platformOptions(own[r.slug]||'', ['', 'Global default ('+(/^(windows|linux)$/.test(global)?HOST(D):global)+')'])+'</select></div></div>')
      + '</div></div>';
  }

  // ---------- Peers ----------
  function peersSection(){
    const l=D.peers||[], res=ui.results.peers, b=busy('peers'), dis=b?' disabled':'';
    const STATE={connected:['ok','pass','connected'],connecting:['','loading','connecting…'],offline:['','debug-disconnect','not connected'],unusable:['warn','warning','can’t be used']};
    const card=p=>{ const s=STATE[p.state]||STATE.offline; return '<div class="card"><div class="hd"><div class="ico">'+ico(p.platform==='windows'?'window':'terminal-linux')+'</div><div class="main"><div class="name">'+esc(p.name)
      + '<span class="chip '+s[0]+'">'+ico(s[1],p.state==='connecting'?'spin':'')+s[2]+'</span>'+(p.state==='connected'?'<span class="chip">'+p.worktrees+' worktree'+(p.worktrees===1?'':'s')+'</span>':'')+'</div>'
      + '<div class="sub" title="'+esc((p.command||[]).join(' '))+'">'+(p.detail?esc(p.detail):'<span class="mono">'+esc(p.dev_root||(p.command||[]).join(' '))+'</span>'+(p.version?' · '+esc(p.version):''))+'</div></div><div class="acts">'
      + (p.state==='connected'?'':'<button class="secondary" data-act="peerRetry" data-n="'+esc(p.name)+'">'+ico('plug')+'Connect</button>')
      + '<button class="icon danger" title="Remove" data-act="peerRm" data-n="'+esc(p.name)+'"'+dis+'>'+ico('trash')+'</button></div></div></div>'; };
    const found=(ui.peersFound||[]).filter(f=>!f.added&&!l.some(p=>p.name===f.name));
    // from Windows, WSL is a part of this install: a switch per distro
    const inWsl=p=>{ const c=p.command||[], i=c.indexOf('-d'); return /(^|[\\\\/])wsl(\\.exe)?$/i.test(c[0]||'')&&i>0?c[i+1]:''; };
    if(HOST(D)==='Windows'){
      const names=(Array.isArray(D.platforms)?D.platforms:[]).filter(p=>p.kind==='wsl').map(p=>p.distro);
      for(const p of l) if(inWsl(p)&&!names.includes(inWsl(p))) names.push(inWsl(p));
      const others=l.filter(p=>!inWsl(p));
      const row=n=>{ const on=l.filter(p=>inWsl(p)===n), p=on[0], s=p&&(STATE[p.state]||STATE.offline), wait=b&&ui.peerWait===n;
        return '<div class="card"><div class="hd"><div class="ico">'+ico('terminal-linux')+'</div><div class="main"><div class="name">'+esc(n)
          + (wait?'<span class="chip">'+ico('loading','spin')+'working… this can take a minute</span>':p?'<span class="chip '+s[0]+'">'+ico(s[1],p.state==='connecting'?'spin':'')+(p.state==='connected'?'on':s[2])+'</span>':'<span class="chip">off</span>')
          + (p&&p.state==='connected'?'<span class="chip">'+p.worktrees+' worktree'+(p.worktrees===1?'':'s')+'</span>':'')+'</div>'
          + '<div class="sub">'+(p?(p.detail?esc(p.detail):'<span class="mono">'+esc(p.dev_root||'')+'</span>'+(p.version?' · '+esc(p.version):'')):'Turn it on to run sessions in it. WorkTreeDev is installed there if it isn’t yet, in <span class="mono">~/worktree-dev</span>.')+'</div></div><div class="acts">'
          + (p&&p.state!=='connected'?'<button class="secondary" data-act="peerRetry" data-n="'+esc(p.name)+'">'+ico('plug')+'Connect</button>':'')
          + (p?'<button class="secondary" data-act="peerOff" data-n="'+esc(p.name)+'" data-d="'+esc(n)+'"'+dis+'>Turn off</button>':'<button class="primary" data-act="peerOn" data-n="'+esc(n)+'" data-d="'+esc(n)+'"'+dis+'>Turn on</button>')+'</div></div></div>'; };
      return (names.map(row).join('')||'<div class="empty">No WSL distro found.</div>')+others.map(card).join('')
        + (res?'<div class="note '+(res.ok?'ok':'err')+'"><div>'+res.html+'</div></div>':'')
        + '<div class="help">It starts, stops, restarts and updates with the daemon here, and uses your customizations. It has its own repositories and sign-ins.</div>';
    }
    return l.map(card).join('')
      + found.map((f,i)=>'<div class="card"><div class="hd"><div class="ico">'+ico('search')+'</div><div class="main"><div class="name">'+esc(f.name)+'<span class="chip">found</span></div><div class="sub mono">'+esc(f.command.join(' '))+'</div></div><div class="acts"><button class="primary" data-act="peerAdd" data-i="'+i+'"'+dis+'>'+ico('add')+'Add</button></div></div></div>').join('')
      + (res?'<div class="note '+(res.ok?'ok':'err')+'"><div>'+res.html+'</div></div>':'')
      + '<button class="secondary" data-act="peerDetect"'+dis+'>'+ico(b?'loading':'search',b?'spin':'')+'Look for one</button>'
      + '<div class="help">Its worktrees join the roster with a badge. Only the command shown is run, and nothing listens on the network. Removing it here changes nothing on its side. CPU and memory stay per side.</div>';
  }

  // ---------- GitHub ----------
  function githubSection(){
    const g=D.env.github||{};
    if(!g.installed) return '<div class="note warn">'+ico('warning')+'<div>The GitHub CLI isn’t installed: <span class="mono">'+(HOST(D)==='Linux'?'see cli.github.com':'winget install GitHub.cli')+'</span></div></div>';
    if(!g.logged_in) return '<div class="note warn">'+ico('github')+'<div>Not logged in to GitHub. Issue pickers need it.</div></div><button class="primary" data-act="ghLogin">'+ico('sign-in')+'Log in to GitHub</button>';
    return '<div class="card"><div class="hd"><div class="ico">'+ico('github')+'</div><div class="main"><div class="name">'+esc(g.login)+'<span class="chip ok">'+ico('pass')+'logged in</span>'
      + (g.has_project_scope?'<span class="chip ok">project access</span>':'<span class="chip warn">no project access</span>')+'</div>'
      + '<div class="sub">scopes: '+esc((g.scopes||[]).join(', ')||'none')+'</div></div><div class="acts">'
      + (g.has_project_scope?'':'<button class="secondary" data-act="ghScopes">'+ico('key')+'Grant project access</button>')
      + '<button class="icon" title="Re-check" data-act="reload">'+ico('refresh')+'</button></div></div></div>'
      + (g.has_project_scope?'':'<div class="help">Project boards as an issue source need the <span class="mono">read:project</span> scope (and <span class="mono">project</span> to move cards).</div>');
  }

  // ---------- Daemon & tray ----------
  const restartAllBtn=()=>'<button class="secondary" data-act="restartAll" title="Restarts the daemon here and on every connected install, then reloads this window">'+ico('debug-restart')+'Restart all &amp; reload</button>';
  function daemonSection(){
    const d=D.daemon||{};
    if(!d.installed) return '<div class="note warn">'+ico('warning')+'<div>wtd isn’t installed — run the WorkTreeDev installer, or <span class="mono">install.sh</span> from a checkout (needs Rust).</div></div>';
    return '<div class="card"><div class="hd"><div class="ico">'+ico('server-process')+'</div><div class="main"><div class="name">Daemon'
      + (d.running?'<span class="chip ok">'+ico('circle-filled')+'running</span>':'<span class="chip">'+ico('circle-outline')+'stopped</span>')+'</div>'
      + '<div class="sub">Live status, git state, usage and metrics. It never starts by itself. Stopping it ends the sessions it hosts; they resume when you reopen them.'+(HOST(D)==='Windows'&&(D.peers||[]).length?' WSL starts and stops with it.':'')+'</div></div><div class="acts">'
      + (d.running?'<button class="secondary" data-act="daemon" data-v="0">'+ico('debug-stop')+'Stop</button>':'<button class="primary" data-act="daemon" data-v="1">'+ico('play')+'Start</button>')
      + restartAllBtn()+'</div></div></div>'
      + (HOST(D)==='Linux'?'':'<div class="card"><div class="hd"><div class="ico">'+ico('pulse')+'</div><div class="main"><div class="name">Tray icon</div>'
      + '<div class="sub">Start/stop the daemon and jump to this window from the notification area.</div></div><div class="acts">'
      + '<button class="secondary" data-act="traySpawn">'+ico('eye')+'Show icon</button></div></div>'
      + '<div class="body"><label class="toggle"><input type="checkbox" data-act="trayLogon"'+(D.env.tray_logon?' checked':'')+'> Start the tray icon when I sign in to Windows</label>'
      + '<div class="help">Only the icon starts — not the daemon. New icons land in the taskbar’s ^ overflow; drag it onto the taskbar to keep it visible.</div></div></div>');
  }

  // ---------- Automation ----------
  function terminalsSection(){
    const s=D.editor||{}, off=s.sessionShell===false;
    const row=(key,label,help,dis)=>'<label class="toggle"'+(dis?' style="opacity:.55"':'')+'><input type="checkbox" data-act="editorSet" data-name="'+key+'"'+(s[key]!==false?' checked':'')+(dis?' disabled':'')+'> '+label+'</label><div class="help">'+help+'</div>';
    return '<div class="card"><div class="body">'
      + row('sessionShell','Show a terminal under each session','A plain shell in the selected worktree, in the bottom panel.')
      + row('sharedShell','Share one terminal between worktrees','It changes folder when you select another worktree. If it is running something, it stays with its worktree and another one opens. Off: every worktree has its own.', off)
      + row('shellLog','Let agents read it','Records what you run there, on this machine only, so the worktree’s agent can read it with <span class="mono">wtd term</span>.', off)
      + '</div></div>';
  }
  function automationSection(){
    const s=D.automation;
    if(!s) return '<div class="empty">Unavailable: this needs a newer wtd.</div>';
    const row=(key,label,help)=>'<label class="toggle"><input type="checkbox" data-act="autoSet" data-name="'+key+'"'+(s[key]?' checked':'')+'> '+label+'</label><div class="help">'+help+'</div>';
    // one tick per account; a single account, or an older wtd, has just the switch
    const own=s.resumeAfterLimitAccounts, all=Array.isArray(D.accounts)?D.accounts:[];
    const accts=all.filter(a=>a.provider==='claude').map(a=>({key:a.name,name:a.name,email:a.email,on:s.resumeAfterLimit}))
      .concat(all.filter(a=>a.provider==='codex'&&a.logged_in).map(a=>({key:'codex:'+a.name,name:'Codex · '+a.name,email:a.email,on:false})));
    const RESUME='Continue sessions after a usage limit resets';
    const resume=help=>!own||accts.length<2&&!Object.keys(own).length?row('resumeAfterLimit',RESUME,help)
      : '<div>'+RESUME+', for these accounts:</div>'+accts.map(a=>'<label class="toggle" style="margin-left:18px"><input type="checkbox" data-act="autoSet" data-name="resumeAfterLimit" data-account="'+esc(a.key)+'"'
        + ((a.key in own?own[a.key]:a.on)?' checked':'')+'> '+esc(a.name)+(a.email?' <span class="muted">'+esc(a.email)+'</span>':'')+'</label>').join('')+'<div class="help">'+help+'</div>';
    return '<div class="card"><div class="body">'
      + row('doneOnMerge','Mark a worktree done when its PR is merged','Checks GitHub every few minutes. Leaves it alone if it is working or on hold, or has uncommitted changes or newer commits. Nothing is archived or deleted.')
      + resume('A minute or two after the reset, sends “continue where you left off” to each session the limit stopped. <b>This uses your quota while you may be away.</b> Skipped if you typed in the session, or it is waiting for an answer. The row shows when it will happen.')
      + row('dailyLog','Keep a daily log','Your commits, PRs, tickets and finished worktrees, per day. Stays on this machine. Open it with <span class="mono">wtd daylog</span> or Daily log in the panel’s … menu.')
      + row('dailyLogSummaries','Have Claude sum up each finished day','Sends that day’s log to Claude (Haiku), which uses your quota. Only for repo owners with their own login under Defaults → Reviews, and only through that login.')
      + '</div></div>';
  }

  // ---------- Updates ----------
  function updResult(r){
    const l=(r.peers||[]).map(p=>p.ok?esc(p.name)+' is now on '+esc(p.to)+'.':esc(p.name)+' wasn’t updated: '+esc(p.error));
    if(r.updated) l.push('This side is now on '+esc(r.updated)+'. <button class="secondary" data-act="reloadWindow">Reload window</button>');
    return l.length?{ok:(r.peers||[]).every(p=>p.ok), html:l.join('<br>')}:null;
  }
  function updatesSection(){
    const u=D.update;
    if(!u) return '<div class="empty">Update status unavailable.</div>';
    const v=esc(u.version||'?');
    if(u.mode==='dev') return '<div class="card"><div class="hd"><div class="ico">'+ico('beaker')+'</div><div class="main"><div class="name">Dev build '+v+'</div>'
      + '<div class="sub">This is a source checkout, so automatic updates are off. Update it with git and <span class="mono">install.sh</span>.</div></div></div></div>';
    const channels=opt=>'<div class="row"><label class="k">Channel</label><div class="v"><select data-act="updChannel">'+opt((u.settings||{}).channel,[['stable','Stable'],['beta','Beta (prereleases)']])+'</select></div></div>';
    const opt=(cur,list)=>list.map(([k,l])=>'<option value="'+k+'"'+(cur===k?' selected':'')+'>'+l+'</option>').join('');
    if(u.mode==='side'){
      const b=busy('upd');
      // connected side-by-side installs in WSL: updated along with this one
      const wsl=(D.peers||[]).filter(p=>p.state==='connected'&&p.version&&/\\/\\.wtd\\/bin\\/wtd$/.test((p.command||[]).slice(-3)[0]||'')), behind=wsl.filter(p=>p.version!==(u.latest||u.version));
      return '<div class="card"><div class="hd"><div class="ico">'+ico('cloud-download')+'</div><div class="main"><div class="name">WorkTreeDev '+v+'<span class="chip">side by side</span></div>'
        + '<div class="sub">'+(b?(ui.setupPct?esc(ui.setupPct):'Checking…'):u.error?'Last check failed: '+esc(u.error):u.latest?esc(u.latest)+' is available':behind.length?esc(behind.map(p=>p.name+' is on '+p.version).join(', ')):u.last_check?'Up to date · checked '+new Date(u.last_check*1000).toLocaleString():'Not checked yet')+'</div></div><div class="acts">'
        + (u.latest||behind.length?'<button class="primary" data-act="updSetup"'+(b?' disabled':'')+'>'+ico(b?'loading':'cloud-download',b?'spin':'')+'Update</button>':'')
        + '<button class="secondary" data-act="updCheck"'+(b?' disabled':'')+'>'+ico('refresh')+'Check now</button>'+restartAllBtn()+'</div></div><div class="body">'
        + (ui.results.upd?'<div class="note '+(ui.results.upd.ok?'ok':'err')+'">'+ico(ui.results.upd.ok?'pass':'error')+'<div>'+ui.results.upd.html+'</div></div>':'')
        + '<div class="help" style="margin:0 0 10px">'+(wsl.length?'Updates this side and '+esc(wsl.map(p=>p.name).join(', ')):'Updates')+' in the background, then restarts the daemon'+(wsl.length?'s':'')+'. Live sessions are interrupted, then resumed.'+'</div>'
        + channels(opt)+'</div></div>';
    }
    const s=u.settings||{}, p=u.progress, pct=p&&p.total?Math.floor(p.done*100/p.total):null;
    const state = u.phase==='applying' ? 'Updating to '+esc(u.staged||u.latest||'')+'…'
      : u.staged ? esc(u.staged)+' is ready to install'+(u.hosted_sessions?' — '+u.hosted_sessions+' live session'+(u.hosted_sessions===1?'':'s')+' in the daemon would end':'')
      : u.phase==='downloading' ? 'Downloading '+esc(u.latest||'')+(pct!=null?' — '+pct+'%':'')
      : u.phase==='checking' ? 'Checking…'
      : u.error ? 'Last check failed: '+esc(u.error)
      : 'Up to date'+(u.last_check?' · checked '+new Date(u.last_check*1000).toLocaleString():'');
    return '<div class="card"><div class="hd"><div class="ico">'+ico('cloud-download')+'</div><div class="main"><div class="name">WorkTreeDev '+v+'</div>'
      + '<div class="sub">'+state+'</div></div><div class="acts">'
      + (u.staged&&u.phase!=='applying'?'<button class="primary" data-act="updApply">'+ico('debug-restart')+'Restart to update</button>':'')
      + '<button class="secondary" data-act="updCheck"'+(u.phase==='checking'||u.phase==='downloading'?' disabled':'')+'>'+ico('refresh')+'Check now</button></div></div>'
      + '<div class="body"><label class="toggle"><input type="checkbox" data-act="updAuto"'+(s.auto!==false?' checked':'')+'> Update automatically</label>'
      + '<div class="help">Checks every 6 hours, downloads in the background, and installs when no agent session is running in the daemon (or at the next sign-in). The previous version is kept and restored if the new one doesn’t start.</div>'
      + channels(opt)
      + '<div class="row"><label class="k">While sessions are live</label><div class="v"><select data-act="updLive">'
      + opt(s.restartWithLiveSessions,[['never','Wait until they end'],['ask','Ask me (Restart to update)'],['auto','Restart anyway']])+'</select></div></div>'
      + ((u.failed||[]).length?'<div class="help">Skipped (failed to start, rolled back): '+u.failed.map(esc).join(', ')+'</div>':'')
      + '</div></div>';
  }

  function section(id,icon,title,lead,body){ return '<section id="'+id+'"><h2>'+ico(icon)+title+'</h2>'+(lead?'<p class="lead">'+lead+'</p>':'')+body+'</section>'; }
  function render(){
    if(!D) return;
    const repos=Array.isArray(D.repos)?D.repos:[];
    const scroll=document.scrollingElement.scrollTop;
    const was=document.activeElement, focusId=was&&was.id, caret=was&&was.selectionStart;
    document.getElementById('main').innerHTML =
        section('repos','repo','Repositories','Each repo is cloned once; worktrees branch off it. Link a repo to GitHub to pick issues when starting a session.',
          (D.repos&&D.repos.error?'<div class="note err">'+esc(D.repos.error)+'</div>':'')+reposDirCard()+(repos.length?foldRepos('repos', repos, r=>r.kind!=='folder'||r.worktrees||r.archived||r.base||(r.github&&r.github.issueSource), repoCard, 'repo:'):'<div class="empty">No repositories yet.</div>')+addRepoCard())
      + section('identities','person','Identities','Keep git identities apart, e.g. personal and work: commits and pushes that would mix them are refused, and each session gets its owner’s email and logins. Off until you add one.', identitiesHtml())
      + section('guardrails','shield','PR guardrails','Checks a worktree must pass before it can be marked PR-ready (<span class="mono">agent pr</span> / <span class="mono">/pr</span>), and branches nothing may push. Enforced by wtd and a git pre-push hook — not just instructions to the agent.', guardrailsSection())
      + section('custom','extensions','Customizations','Presets for Claude and Codex (skills, subagents, commands, rules, tools, CLAUDE.md / AGENTS.md and hooks) for every worktree, one repo’s, or one platform’s. Kept in <span class="mono">.wtd/custom</span> (yours, not in git) and applied each time a session opens.'+(HOST(D)==='Windows'&&(D.peers||[]).length?' Sessions in a connected WSL install get them too, except hooks and env files; its own copy of an item wins.':''), customSection())
      + section('accounts','account','Accounts','Claude and Codex logins. Usage and billing follow the account a session runs under.', accountsSection())
      + section('defaults','settings','Defaults','Which login each kind of work uses unless you choose otherwise.', defaultsSection())
      + section('migrate','history','Migrate','Bring over the worktrees and history of another install on this machine.', migrateSection())
      + section('platforms','vm','Platforms','Run a worktree on Windows or inside a WSL distro (its own clone in the distro’s filesystem). Pick per session in New Session; set the defaults here.', platformsSection())
      + (HOST(D)==='Windows'?section('peers','terminal-linux','WSL','Run sessions inside a WSL distro, managed from here.', peersSection())
      : section('peers','remote','Other side','A second WorkTreeDev on this machine (Windows from WSL), managed from here too.', peersSection()))
      + section('github','github','GitHub','Used to list issues and project items in New Session.', githubSection())
      + section('terminals','terminal','Terminals','The shell in VS Code’s bottom panel.', terminalsSection())
      + section('automation','zap','Automation','What the daemon does by itself while it runs.', automationSection())
      + section('daemon','server-process',HOST(D)==='Linux'?'Daemon':'Daemon & tray','', daemonSection())
      + section('updates','cloud-download','Updates','', updatesSection());
    document.getElementById('navTray').hidden=HOST(D)==='Linux';
    document.getElementById('navPeers').textContent=HOST(D)==='Windows'?'WSL':'Other side';
    document.scrollingElement.scrollTop=scroll;
    if(focusId){ const el=document.getElementById(focusId); if(el){ el.focus(); if(el.setSelectionRange) el.setSelectionRange(caret==null?el.value.length:caret, caret==null?el.value.length:caret); } }
    spy();
  }

  // ---------- form state ----------
  function setPath(o,path,v){ const ks=path.split('.'); let x=o; for(let i=0;i<ks.length-1;i++){ x[ks[i]]=x[ks[i]]||{}; x=x[ks[i]]; } x[ks[ks.length-1]]=v; }
  document.addEventListener('input', e=>{
    const t=e.target;
    if(t.id==='addUrl'){ const f=ui.forms['repo:+']; f.url=t.value; const m=t.value.match(/([^\\/:]+?)(\\.git)?\\/?$/); if(m&&!f.slugTouched){ f.slug=m[1].toLowerCase().replace(/[^a-z0-9_-]/g,'-'); const s=document.getElementById('addSlug'); if(s) s.value=f.slug; } return; }
    if(t.id==='addSlug'){ ui.forms['repo:+'].slug=t.value; ui.forms['repo:+'].slugTouched=true; return; }
    if(t.dataset.filter){ ui.filter[t.dataset.filter]=t.value; render(); return; }
    if(t.dataset.login){ const s=ui.logins[t.dataset.login]; if(s) s.input=t.value; return; }
    if(t.id==='acctName'){ ui.forms['acct:+'].name=t.value; return; }
    if(t.dataset.gr){ const f=ui.forms[t.dataset.k]; if(f) f[t.dataset.gr]=t.type==='checkbox'?t.checked:t.value; if(t.type==='checkbox') render(); return; }
    const k=t.dataset.k, fp=t.dataset.f; if(!k||!fp) return;
    const f=ui.forms[k];
    if(fp==='src.labels') setPath(f,'issueSource.labels',t.value.split(',').map(s=>s.trim()).filter(Boolean));
    else if(fp==='src.offer'){ const all=[...document.querySelectorAll('input[data-f="src.offer"][data-k="'+k+'"]')].filter(x=>x.checked).map(x=>x.value); setPath(f,'issueSource.offer',all); }
    else if(fp==='src.url'){ setPath(f,'issueSource.url',t.value); parseProjectUrl(f); }
    else if(fp==='src.statusField'){ setPath(f,'issueSource.statusField',t.value); render(); }
    else if(fp.startsWith('src.')) setPath(f,'issueSource.'+fp.slice(4),t.value);
    else f[fp]=t.value;
  });
  document.addEventListener('keydown', e=>{ if(e.key==='Enter'&&e.target.dataset&&e.target.dataset.login) sendCode(e.target.dataset.login); });
  document.addEventListener('change', e=>{
    const t=e.target;
    if(t.dataset.act==='loginPlace'){ ui.loginPlace=t.value; vsc.setState({loginPlace:t.value}); }
    else if(t.dataset.act==='role') send({op:'roleSet', peer:t.dataset.peer, role:t.dataset.role, target:t.value});
    else if(t.dataset.act==='platformSet') send({op:'platformSet', repo:t.dataset.repo||null, value:t.value});
    else if(t.dataset.act==='boardSet'||t.dataset.act==='baseSet'){ delete ui.results['set:'+t.dataset.slug]; send({op:t.dataset.act, key:'set:'+t.dataset.slug, slug:t.dataset.slug, value:t.value.trim()}); }
    else if(t.dataset.act==='reviewFor') send({op:'reviewFor', owner:t.dataset.owner, value:t.value});
    else if(t.dataset.act==='editorSet') send({op:'editorSet', name:t.dataset.name, on:t.checked});
    else if(t.dataset.act==='autoSet') send({op:'autoSet', name:t.dataset.name, on:t.checked, account:t.dataset.account||null});
    else if(t.dataset.act==='trayLogon') send({op:'trayLogon', on:t.checked});
    else if(t.dataset.act==='updAuto') send({op:'updConfig', flag:'--auto', value:t.checked?'on':'off'});
    else if(t.dataset.act==='updChannel') send({op:'updConfig', flag:'--channel', value:t.value});
    else if(t.dataset.act==='updLive') send({op:'updConfig', flag:'--live', value:t.value});
    else if(t.dataset.act==='customAddRepo' && t.value) send({op:'customEdit', file:'CLAUDE.md', repo:t.value});
    else if(t.dataset.act==='customAddPlatform' && t.value) send({op:'customEdit', file:'CLAUDE.md', repo:t.dataset.repo||null, platform:t.value});
    else if(t.dataset.act==='customDisable' && t.value) send({op:'customToggle', on:false, item:t.value, repo:t.dataset.repo||null, platform:t.dataset.platform||null});
    else if(t.dataset.f==='src.onStart'||t.dataset.f==='src.statusField'){ const f=ui.forms[t.dataset.k]; setPath(f,'issueSource.'+t.dataset.f.slice(4),t.value); }
  });
  function parseProjectUrl(f){
    const s=f.issueSource; const m=(s.url||'').match(/github\\.com\\/(orgs|users)\\/([^\\/]+)\\/projects\\/(\\d+)/);
    if(m){ s.ownerType=m[1]==='orgs'?'org':'user'; s.owner=m[2]; s.number=parseInt(m[3],10); }
  }
  function cleanGithub(f){
    const out={}; if(f.repo) out.repo=f.repo;
    const s=f.issueSource;
    if(s&&s.kind==='repo') out.issueSource={kind:'repo', repo:s.repo, labels:s.labels||[], assignee:s.assignee||''};
    if(s&&s.kind==='project') out.issueSource={kind:'project', owner:s.owner, ownerType:s.ownerType||'user', number:s.number,
        statusField:s.statusField||'Status', offer:s.offer||[], onStart:s.onStart||''};
    return Object.keys(out).length?out:null;
  }

  // ---------- actions ----------
  document.addEventListener('click', e=>{
    const n=e.target.closest('[data-to]'); if(n){ document.getElementById(n.dataset.to).scrollIntoView({behavior:'smooth'}); return; }
    const b=e.target.closest('[data-act]'); if(!b||b.disabled) return;
    const a=b.dataset.act, k=b.dataset.k;
    if(a==='role'||a==='autoSet'||a==='editorSet'||a==='trayLogon'||a==='updAuto'||a==='updChannel'||a==='updLive'||a==='customAddRepo'||a==='customAddPlatform'||a==='customDisable'||a==='platformSet'||a==='boardSet'||a==='baseSet'||a==='reviewFor'||a==='loginPlace') return;   // handled on change
    if(a==='toggle'){ ui.open[k]=!ui.open[k]; render(); }
    else if(a==='kind'){ const f=ui.forms[k]; const v=b.dataset.v; const slug=k.slice(5); const r=D.repos.find(x=>x.slug===slug)||{};
      f.issueSource = v==='none'?null:(v==='repo'?{kind:'repo',repo:(f.repo||r.github_detected||''),labels:[],assignee:''}:{kind:'project'});
      delete ui.results[k]; render(); }
    else if(a==='loadFields'){ const f=ui.forms[k]; parseProjectUrl(f); const s=f.issueSource;
      if(!s.owner||!s.number){ ui.results[k]={ok:false,html:'Paste a project URL like https://github.com/users/you/projects/1'}; return render(); }
      ui.busy[k+':fields']=true; render(); send({op:'projectFields', key:k, owner:s.owner, number:s.number}); }
    else if(a==='saveGh'||a==='testGh'){ const f=ui.forms[k]; if(f.issueSource&&f.issueSource.kind==='project') parseProjectUrl(f);
      ui.busy[k+':'+(a==='saveGh'?'save':'test')]=true; delete ui.results[k]; render();
      send({op:'repoSetGithub', key:k, slug:b.dataset.slug, github:cleanGithub(f), then:a==='testGh'?'test':null}); }
    else if(a==='repoFetch'){ const kk='repo:'+b.dataset.slug; ui.busy[kk]=true; ui.logs[kk]=[]; render(); send({op:'repoFetch', key:kk, slug:b.dataset.slug}); }
    else if(a==='repoRm') send({op:'repoRm', slug:b.dataset.slug});
    else if(a==='addMode'){ ui.addMode=b.dataset.v; delete ui.results['repo:+']; render(); }
    else if(a==='repoAdd'){ const f=ui.forms['repo:+']; const local=ui.addMode==='local';
      if(!f.slug||(!local&&!f.url)){ ui.results['repo:+']={ok:false,html:local?'Give it a short name.':'Enter a Git URL and a short name.'}; return render(); }
      ui.busy['repo:+']=true; ui.logs['repo:+']=[]; delete ui.results['repo:+']; render(); send({op:'repoAdd', key:'repo:+', slug:f.slug, url:f.url, local}); }
    else if(a==='acctAt'){ ui.forms['acct:+'].at=b.dataset.v; render(); }
    else if(a==='acctProv'){ ui.forms['acct:+'].provider=b.dataset.v; render(); }
    else if(a==='accountAdd'){ const f=ui.forms['acct:+']; if(!f.name){ ui.results['acct:+']={ok:false,html:'Give the account a name.'}; return render(); }
      delete ui.results['acct:+']; const at=f.at==null?'all':f.at; send({op:'accountAdd', key:'acct:+', provider:f.provider, name:f.name, peers:at==='all'?[''].concat((D.sides||[]).map(s=>s.peer)):[at]}); }
    else if(a==='accountLogin') send({op:'accountLogin', provider:b.dataset.p, name:b.dataset.n, peer:b.dataset.peer});
    else if(a==='loginRetry') { const i=k.indexOf('/'), r=k.slice(i+1); send({op:'accountLogin', peer:i<0?'':k.slice(0,i), provider:r.split(':')[0], name:r.slice(r.indexOf(':')+1)}); }
    else if(a==='loginCancel'){ delete ui.logins[k]; render(); send({op:'loginCancel', key:k}); }
    else if(a==='loginOpen') send({op:'loginOpen', key:k, place:ui.loginPlace||'default'});
    else if(a==='loginCopy'){ const s=ui.logins[k]; s.copied=true; render(); setTimeout(()=>{ s.copied=false; render(); }, 1500); send({op:'loginOpen', key:k, place:'copy'}); }
    else if(a==='loginSend') sendCode(k);
    else if(a==='accountRm') send({op:'accountRm', provider:b.dataset.p, name:b.dataset.n, peer:b.dataset.peer, dir:b.dataset.dir});
    else if(a==='installCodex') send({op:'installCodex'});
    else if(a==='ghLogin') send({op:'ghLogin'});
    else if(a==='ghScopes') send({op:'ghScopes'});
    else if(a==='reload') send({op:'reload'});
    else if(a==='daemon') send({op:'daemonToggle', want:b.dataset.v==='1'});
    else if(a==='traySpawn') send({op:'traySpawn'});
    else if((a==='updCheck'&&D.update&&D.update.mode==='side')||a==='updSetup'){ ui.busy.upd=true; ui.setupPct=''; delete ui.results.upd; render(); send({op:a, key:'upd'}); }
    else if(a==='updCheck') send({op:'updCheck'});
    else if(a==='updApply') send({op:'updApply'});
    else if(a==='reloadWindow') send({op:'reloadWindow'});
    else if(a==='restartAll') send({op:'restartAll'});
    else if(a==='reposDirPick') send({op:'reposDirPick'});
    else if(a==='reposDirPickWsl') send({op:'reposDirPickWsl'});
    else if(a==='reposDirClear') send({op:'reposDirClear'});
    else if(a==='migrateLink'||a==='migrateUnlink'||a==='migratePick'){ ui.busy.migrate=true; delete ui.results.migrate; render(); send({op:a, key:'migrate', dir:b.dataset.dir}); }
    else if(a==='peerRetry') send({op:'peerRetry', key:'peers', name:b.dataset.n});
    else if(a==='peerOn'||a==='peerOff'){ ui.busy.peers=true; ui.peerWait=b.dataset.d; delete ui.results.peers; render(); send({op:a, key:'peers', name:b.dataset.n}); }
    else if(a==='peerDetect'||a==='peerRm'||a==='peerAdd'){ const f=a==='peerAdd'?(ui.peersFound||[]).filter(f=>!f.added&&!(D.peers||[]).some(p=>p.name===f.name))[+b.dataset.i]:{name:b.dataset.n};
      ui.busy.peers=true; delete ui.results.peers; render(); send({op:a, key:'peers', name:f.name, command:f.command}); }
    else if(a==='platformsRefresh') send({op:'platformsRefresh'});
    else if(a==='grSave'){ delete ui.results[k]; send({op:'guardSave', key:k, slug:b.dataset.slug, value:grValue(ui.forms[k])}); }
    else if(a==='grReset'){ delete ui.forms[k]; delete ui.results[k]; send({op:'guardSave', key:k, slug:b.dataset.slug, value:null}); }
    else if(a==='customOpen') send({op:'customOpen', repo:b.dataset.repo||null, platform:b.dataset.platform||null});
    else if(a==='customShow') send({op:'customShow', kind:b.dataset.kind, name:b.dataset.name, repo:b.dataset.repo||null, platform:b.dataset.platform||null});
    else if(a==='customNew') send({op:'customNew', kind:b.dataset.kind, repo:b.dataset.repo||null, platform:b.dataset.platform||null});
    else if(a==='customEdit') send({op:'customEdit', file:b.dataset.file, repo:b.dataset.repo||null, platform:b.dataset.platform||null});
    else if(a==='customToggle') send({op:'customToggle', on:b.dataset.on==='1', item:b.dataset.item, repo:b.dataset.repo||null, platform:b.dataset.platform||null});
    else if(a==='customApply'){ ui.busy['custom:apply']=true; render(); send({op:'customApply', key:'custom:apply'}); }
  });

  // nav highlight follows scroll
  function spy(){ const ids=['repos','identities','guardrails','custom','accounts','defaults','migrate','platforms','peers','github','terminals','automation','daemon','updates']; let cur=ids[0];
    for(const id of ids){ const s=document.getElementById(id); if(s && s.getBoundingClientRect().top<120) cur=id; }
    document.querySelectorAll('nav a').forEach(a=>a.classList.toggle('on', a.dataset.to===cur)); }
  window.addEventListener('scroll', spy, {passive:true});

  window.addEventListener('message', e=>{
    const m=e.data; if(!m) return;
    if(m.type==='data'){ D=m;
      // fresh server state for collapsed cards; an open form keeps its unsaved edits across reloads
      Object.keys(ui.forms).forEach(k=>{ if((k.startsWith('repo:') && k!=='repo:+' || k.startsWith('gr:')) && !ui.open[k]) delete ui.forms[k]; });
      render(); }
    else if(m.type==='live'){ if(D){ D.daemon=m.daemon; D.usage=m.usage; if(m.peers) D.peers=m.peers; if(m.update) D.update=m.update; render(); } }
    else if(m.type==='login'){
      const was=ui.logins[m.key]||{}, first=m.state==='ready'&&!was.url;
      ui.logins[m.key]=m.state==='starting'?{state:m.state}:Object.assign({}, was, {error:null}, m);
      if(m.state==='done') setTimeout(()=>{ if((ui.logins[m.key]||{}).state==='done'){ delete ui.logins[m.key]; render(); } }, 4000);
      render();
      if(first||m.error){ const i=document.getElementById('loginCode:'+m.key); if(i) i.focus(); }
    }
    else if(m.type==='editor'){ if(D){ D.editor=m.editor; render(); } }
    else if(m.type==='codex'){ if(D){ D.codexBusy=!!m.busy; ui.codex=m.results||[]; render(); } }
    else if(m.type==='setup'){ ui.setupPct=m.text; render(); }
    else if(m.type==='log'){ (ui.logs[m.key]=ui.logs[m.key]||[]).push(m.line); if(ui.logs[m.key].length>200) ui.logs[m.key].shift();
      render(); }
    else if(m.type==='done'){
      const k=m.key;
      if(k==='upd'){ ui.busy.upd=false; ui.results.upd=m.cancelled?null:!m.ok?{ok:false,html:esc(m.error)}:updResult(m.result||{}); }
      else if(m.op==='repoAdd'){ ui.busy[k]=false; ui.results[k]=m.ok?{ok:true,html:'Added. Start a session on it from New Session.'}:(m.cancelled?null:{ok:false,html:esc(m.error)}); if(m.ok){ ui.forms['repo:+']={}; } }
      else if(m.op==='repoFetch'){ ui.busy[k]=false; if(m.ok) setTimeout(()=>{ delete ui.logs[k]; render(); }, 4000); else (ui.logs[k]=ui.logs[k]||[]).push('✗ '+m.error); }
      else if(m.op==='repoSetGithub'){
        ui.busy[k+':save']=false;
        if(!m.ok){ ui.busy[k+':test']=false; ui.results[k]={ok:false,html:esc(m.error)}; }
        else if(ui.busy[k+':test']){ send({op:'repoTest', key:k, slug:k.slice(5)}); return; }
        else ui.results[k]={ok:true,html:'Saved.'};
      }
      else if(m.op==='repoTest'){ ui.busy[k+':test']=false;
        if(!m.ok) ui.results[k]={ok:false,html:esc(m.error).replace(/\\n/g,'<br>')};
        else { const r=m.result||{}; const items=(r.sample||[]).map(s=>esc(s.number?'#'+s.number+' '+s.title:s.title+(s.status?' ('+s.status+')':''))).join(' · ');
          ui.results[k]={ok:true,html:'Saved — <b>'+r.count+'</b> item'+(r.count===1?'':'s')+' would be offered'+(r.total!=null?' (of '+r.total+' on the board)':'')+(items?': '+items:'.')}; } }
      else if(m.op==='projectFields'){ ui.busy[k+':fields']=false;
        if(!m.ok){ ui.results[k]={ok:false,html:esc(m.error).replace(/\\n/g,'<br>')}; }
        else { ui.fields[k]=(m.result&&m.result.fields)||[]; const s=ui.forms[k].issueSource; if(!s.statusField){ const f=ui.fields[k].find(x=>/status/i.test(x.name))||ui.fields[k][0]; if(f) s.statusField=f.name; } delete ui.results[k]; } }
      else if(m.op==='guardSave'){ ui.results[k]=m.ok?{ok:true,html:'Saved.'}:{ok:false,html:esc(m.error)}; if(m.ok) delete ui.forms[k]; }
      else if(m.op==='customApply'){ ui.busy[k]=false; }
      else if(k==='peers'){ if(m.op!=='peerRetry') ui.busy.peers=false;
        if(!m.ok){ if(!m.cancelled) ui.results.peers={ok:false,html:esc(m.error)}; }
        else if(m.op==='peerDetect'){ ui.peersFound=m.result||[]; if(!ui.peersFound.some(f=>!f.added)) ui.results.peers={ok:true,html:ui.peersFound.length?'Nothing new found.':'None found. If it is installed somewhere else, add it in a terminal: <span class="mono">wtd peer add name -- path/to/wtd bridge --start</span>'}; }
        else if((m.op==='peerAdd'||m.op==='peerOn')&&m.result&&!m.result.ok) ui.results.peers={ok:false,html:'Added, but it doesn’t answer yet: '+esc(m.result.error)}; }
      else if(k==='migrate'){ ui.busy.migrate=false; const r=m.result||{}, miss=r.missing_repos||[];
        if(!m.ok) ui.results.migrate=m.cancelled?null:{ok:false,html:esc(m.error)};
        else ui.results.migrate={ok:true,html:m.op==='migrateUnlink'?'Undone. Its worktrees are untouched.':'Migrated '+r.active+' active and '+r.archived+' archived worktrees.'+(miss.length?' Add these repos before opening theirs: '+miss.map(esc).join(', ')+'.':'')}; }
      else if((m.op==='boardSet'||m.op==='baseSet')&&!m.ok) ui.results[k]={ok:false,html:esc(m.error)};
      else if(m.op==='reposDirPick'||m.op==='reposDirPickWsl'||m.op==='reposDirClear'){ if(!m.ok&&!m.cancelled) ui.results['repo:+']={ok:false,html:esc(m.error)}; }
      else if(m.op==='accountAdd'){ ui.results[k]=m.ok?{ok:true,html:'Created. Sign in to it above.'}:{ok:false,html:esc(m.error)}; if(m.ok) ui.forms['acct:+']={provider:ui.forms['acct:+'].provider}; }
      render();
    }
  });
  const identitiesHtml = __IDENTITIES__(esc, ico, send, render, () => (Array.isArray(D&&D.accounts)?D.accounts:[]).filter(a=>a.provider==='claude').map(a=>a.name));
  send({op:'ready'});
</script></body></html>`.replace('__IDENTITIES__', () => identities.pageScript());
}

module.exports = { SettingsPanel, settingsHtml, customItemFile, wtdStream, lastJson };
