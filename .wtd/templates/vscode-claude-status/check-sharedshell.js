// The shared bottom-panel shell: which shell a worktree gets, and the busy/idle notes from a real bash.
const assert = require('assert');
const cp = require('child_process'), fs = require('fs'), os = require('os'), path = require('path');
const { SharedShells, hookLine } = require('./sharedshell.js');

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'sharedshell-'));
let open = [], now = 1e6;
const mk = (name) => { const t = { name, exitStatus: undefined, typed: [], sendText(s) { this.typed.push(s); } }; open.push(t); return t; };
const make = () => new SharedShells({ dir, create: mk, terminals: () => open, now: () => now });
const at = (id, cd) => ({ id, cd });
const note = (t, s) => fs.writeFileSync(path.join(dir, t.name.slice(-5) + '.state'), s + '\n');

let s = make();
const a = s.forWorktree('r/a', at('local', '/w/a'));
assert.strictEqual(s.forWorktree('r/b', at('local', "/w/it's")), a, 'still starting: the same one, typed ahead');
assert.strictEqual(a.typed[1], "\x05\x15 cd '/w/it'\\''s' && clear");
now += 60000;
assert.notStrictEqual(s.forWorktree('r/a', at('local', '/w/a')), a, 'one that never answered is left alone');
open = [a]; s = make(); note(a, 'idle');
assert.strictEqual(s.forWorktree('r/c', at('local', '/w/c')), a, 'found again after a reload');
note(a, 'busy');
const b = s.forWorktree('r/d', at('local', '/w/d'));
assert.notStrictEqual(b, a, 'a running command is never typed into');
assert.strictEqual(a.typed.length, 3);
assert.strictEqual(s.forWorktree('r/c', at('local', '/w/c')), a, 'and it is still there for its worktree');
note(b, 'idle');
const u = s.forWorktree('r/c2', at('wsl:Ubuntu', '/w/c'));
assert.ok(u !== a && u !== b, 'a distro has its own');
assert.ok(s.ours(b, "cd '/w/d' && clear") === false && s.ours(a, "cd '/w/c' && clear") && !s.ours(a, 'make'), 'our own cd is known');
b.exitStatus = { code: 0 }; s.closed(b);
assert.ok(!fs.existsSync(path.join(dir, b.name.slice(-5) + '.json')));
assert.strictEqual(s.entry({ name: 'bash' }), null);

const cwds = fs.realpathSync(dir), f = path.join(dir, 'real.state');
const bash = process.platform === 'win32' ? 'C:\\Program Files\\Git\\bin\\bash.exe' : 'bash';
let ok = false; try { cp.execFileSync(bash, ['-c', 'exit 0']); ok = true; } catch {}
const done = () => { fs.rmSync(dir, { recursive: true, force: true }); console.log('shared shell: ok'); };
if (!ok) return done();
// an interactive bash reading from a pipe still runs PS0 and PROMPT_COMMAND
const p = cp.spawn(bash, ['--norc', '--noprofile', '-i'], { env: Object.assign({}, process.env, { PROMPT_COMMAND: 'mine=$((mine+1))' }) });
let out = ''; p.stdout.on('data', (d) => { out += d; }); p.stderr.on('data', () => {});
const closed = new Promise((r) => p.on('close', r));   // before it can happen
const state = () => { try { return fs.readFileSync(f, 'utf8').trim(); } catch { return ''; } };
const until = async (what, want) => { for (let i = 0; i < 250; i++) { if (want()) return; await new Promise((r) => setTimeout(r, 20)); } throw new Error('never ' + what + ' (' + state() + ') ' + out); };
(async () => {
  p.stdin.write(hookLine(f) + '; cd ' + "'" + cwds.replace(/\\/g, '/') + "'\n");
  await until('idle', () => state() === 'idle');
  p.stdin.write('sleep 1; echo "done $mine"\n');
  await until('busy', () => state() === 'busy');
  await until('idle again', () => state() === 'idle' && /done [1-9]/.test(out));   // the user's own PROMPT_COMMAND still runs
  p.stdin.write('false\n echo "code $?"\nexit\n');
  await until('exit code kept', () => /code 1/.test(out));
  await closed; done();
})().catch((e) => { console.error(e); p.kill(); process.exit(1); });
