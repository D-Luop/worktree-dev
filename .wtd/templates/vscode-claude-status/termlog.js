// Records what the user runs in a session's shell terminal (`sh · <slug>/<name>`) to
// <worktree>/.claude/term.log, which `wtd term` prints for the agent. Plain text: the command, its
// output, and the exit code when it failed. Local, git-excluded and size-capped; `claudeStatus.shellLog`
// turns it off.
const fs = require('fs'), path = require('path');

const MAX = 400000, KEEP = 200000;   // past MAX bytes, only the last KEEP stay
const FLUSH_MS = 500;                // so a dev server's output shows up while it's still running

// colours, titles, cursor moves, charset switches, other escapes; then the control characters left over
const ESC = /\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[P^_X][^\x1b]*\x1b\\|\x1b\[[0-?]*[ -\/]*[@-~]|\x1b[ -\/]+[0-~]|\x1b[0-Z\\^-~]/g;
const CTRL = /[\x00-\x08\x0b-\x1f\x7f]/g;
// an escape sequence the chunk ends in the middle of
const CUT = /\x1b(?:\][^\x07\x1b]*\x1b?|[P^_X][^\x1b]*\x1b?|\[[0-?]*[ -\/]*|[ -\/]*)?$/;
const ALT = /\x1b\[\?(?:1049|1047|47)([hl])/;   // a full-screen program (vim, less, htop) takes / gives back the screen

// a printed line as it ends up on screen: `\r` starts it over (progress bars), backspace takes one back
function settle(line) {
  const last = line.replace(/\r+$/, '').split('\r').filter((s) => s).pop() || '';
  let out = '';
  for (const c of last) out = c === '\b' ? out.slice(0, -1) : out + c;
  return out.replace(CTRL, '');
}

// Terminal output, in chunks cut anywhere → clean text, whole lines only until end().
class Cleaner {
  constructor() { this.raw = ''; this.line = ''; this.alt = false; }
  push(chunk) {
    let s = this.raw + chunk, text = '';
    const cut = CUT.exec(s);
    this.raw = cut && s.length - cut.index < 4096 ? s.slice(cut.index) : '';
    s = s.slice(0, s.length - this.raw.length);
    for (let m; (m = ALT.exec(s)); s = s.slice(m.index + m[0].length)) {
      if (!this.alt) text += s.slice(0, m.index);
      this.alt = m[1] === 'h';
    }
    if (!this.alt) text += s;
    const lines = (this.line + text.replace(ESC, '')).split('\n');
    this.line = lines.pop();
    return lines.map((l) => settle(l) + '\n').join('');
  }
  end() { const l = settle(this.line); this.line = this.raw = ''; return l ? l + '\n' : ''; }
}

function append(file, text) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.appendFileSync(file, text, { mode: 0o600 });
  if (fs.statSync(file).size <= MAX) return;
  const all = fs.readFileSync(file), from = all.indexOf(10, all.length - KEEP) + 1;
  fs.writeFileSync(file, all.subarray(from));
}

// Record one command. `chunks`: its output (async iterable); `ended`: resolves to its exit code.
async function record(file, command, chunks, ended, flushMs = FLUSH_MS) {
  const c = new Cleaner();
  let buf = '$ ' + command.trim() + '\n', timer = null;
  const flush = () => { clearTimeout(timer); timer = null; const b = buf; buf = ''; if (b) try { append(file, b); } catch {} };   // the folder may be going away
  flush();
  try {
    for await (const d of chunks) {
      buf += c.push(d);
      if (buf && !timer) timer = setTimeout(flush, flushMs);
    }
  } catch {}
  buf += c.end();
  const code = await Promise.race([ended, new Promise((r) => setTimeout(r, 1000))]);
  if (code) buf += '[exit ' + code + ']\n';
  buf += '\n';
  flush();
}

// `fileFor(terminal, command)` → where that terminal's commands go, or null for one we don't record.
function watch(vscode, fileFor) {
  if (typeof vscode.window.onDidStartTerminalShellExecution !== 'function') return { dispose() {} };   // VS Code before 1.93
  const waiting = new Map();   // execution → resolve(exit code)
  const subs = [
    vscode.window.onDidStartTerminalShellExecution((e) => {
      const command = (e.execution.commandLine && e.execution.commandLine.value) || '';
      const file = fileFor(e.terminal, command);
      if (!file || !command.trim()) return;
      const ended = new Promise((r) => waiting.set(e.execution, r));
      record(file, command, e.execution.read(), ended).then(() => waiting.delete(e.execution));
    }),
    vscode.window.onDidEndTerminalShellExecution((e) => { const r = waiting.get(e.execution); if (r) r(e.exitCode); }),
  ];
  return { dispose() { for (const s of subs) s.dispose(); } };
}

module.exports = { watch, record, append, Cleaner, MAX, KEEP };
