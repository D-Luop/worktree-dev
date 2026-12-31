// One bottom-panel shell that follows the selected worktree (`claudeStatus.sharedShell`), instead of one
// per worktree. It changes folder only while it sits at a prompt: the shell itself notes in a file when a
// command starts and ends. One that is running something stays with its worktree, and another is opened.
// Plain functions and a small class, checked with plain node (check-sharedshell.js).

const fs = require('fs');
const path = require('path');

const STARTING_MS = 15000;   // no note yet: still running its startup files, and will read what we type after them
const NAME = /^shell · ([0-9a-z]{5})$/;
const q = (s) => "'" + String(s).replace(/'/g, "'\\''") + "'";

// Typed into a new shell: note `busy` before each command and `idle` at each prompt (bash and zsh)
function hookLine(file, wsl) {
  const f = file.replace(/\\/g, '/');
  return ' __wtd_f=' + (wsl ? '"$(wslpath ' + q(f) + ')"' : q(f)) + '; __wtd_idle() { echo idle >"$__wtd_f"; }; __wtd_busy() { echo busy >"$__wtd_f"; }; '
    + 'if [ -n "$ZSH_VERSION" ]; then precmd_functions+=(__wtd_idle); preexec_functions+=(__wtd_busy); '
    + "else __wtd_n=$'\\n'; PROMPT_COMMAND=\"${PROMPT_COMMAND:+$PROMPT_COMMAND$__wtd_n}__wtd_idle\"; PS0=\"$PS0\"'$(__wtd_busy)'; fi";
}

class SharedShells {
  // deps: { dir, create(name, place) → terminal, terminals() → open ones, now() }
  constructor(deps) { this.d = Object.assign({ now: Date.now }, deps); this.all = []; }

  _file(id, ext) { return path.join(this.d.dir, id + ext); }
  _save(e) { try { fs.writeFileSync(this._file(e.id, '.json'), JSON.stringify({ place: e.place, key: e.key })); } catch {} }
  _live() { this.all = this.all.filter((e) => e.term.exitStatus === undefined); return this.all; }

  // ours, also one VS Code brought back after a reload → its entry
  entry(t) {
    const e = this.all.find((x) => x.term === t);
    if (e) return e;
    const m = NAME.exec((t && ((t.creationOptions && t.creationOptions.name) || t.name)) || '');
    if (!m || t.exitStatus !== undefined) return null;
    try {
      const back = Object.assign({ id: m[1], term: t, at: 0, sent: new Set() }, JSON.parse(fs.readFileSync(this._file(m[1], '.json'), 'utf8')));
      this.all.push(back);
      return back;
    } catch { return null; }
  }

  idle(e) {
    let s = '';
    try { s = fs.readFileSync(this._file(e.id, '.state'), 'utf8').trim(); } catch {}
    return s ? s === 'idle' : this.d.now() - e.at < STARTING_MS;
  }

  _type(e, line) { e.sent.add(line.trim()); return line; }

  // The shell for a worktree: the one already there, else one waiting at a prompt, else a new one.
  // place: { id, cd: folder as that shell sees it, wsl }
  forWorktree(key, place) {
    this.d.terminals().forEach((t) => this.entry(t));
    const here = this._live().filter((e) => e.place === place.id);
    let e = here.find((x) => x.key === key);
    if (e) return e.term;
    const cd = ' cd ' + q(place.cd) + ' && clear';   // a clean screen, unless the cd failed
    e = here.find((x) => this.idle(x));
    if (e) {
      e.key = key;
      e.term.sendText('\x05\x15' + this._type(e, cd));   // whatever was half-typed goes first
    } else {
      const id = Math.random().toString(36).slice(2, 7).padEnd(5, '0');
      fs.mkdirSync(this.d.dir, { recursive: true });
      e = { id, place: place.id, key, at: this.d.now(), sent: new Set(), term: this.d.create('shell · ' + id, place) };
      this.all.push(e);
      e.term.sendText(this._type(e, hookLine(this._file(id, '.state'), place.wsl) + ';' + cd));
    }
    this._save(e);
    return e.term;
  }

  // a line we typed, not the user
  ours(t, command) { const e = this.entry(t); return !!e && e.sent.has(String(command).trim()); }

  closed(t) {
    const e = this.all.find((x) => x.term === t);
    if (!e) return;
    this.all = this.all.filter((x) => x !== e);
    for (const x of ['.json', '.state']) try { fs.unlinkSync(this._file(e.id, x)); } catch {}
  }
}

module.exports = { SharedShells, hookLine, NAME };
