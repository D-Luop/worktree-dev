// Token costs from here and from peers. Run by build-vsix.py.
const assert = require('assert');
const { Costs, EVERY_MS } = require('./costs.js');

(async () => {
  let now = 1e9, asked = [], old = true, changed = 0;
  const c = new Costs({ now: () => now, peers: () => ['wsl'], changed: () => { changed++; }, json: async (a) => {
    asked.push(a.join(' '));
    if (a[0] !== 'peer') return { worktrees: [{ id: 'r/feat/x', cost: 1 }] };
    if (old) return JSON.parse('repo / worktree');
    return { worktrees: [{ id: 'r/feat/x', cost: 2 }] };
  } });
  await Promise.all([c.refresh(), c.refresh()]);
  assert.deepStrictEqual(asked, ['tokens --all --json', 'peer run wsl -- tokens --all --json']);
  assert.deepStrictEqual(c.view().rows.map((r) => r.id), ['r/feat/x']);
  assert.ok(/^wsl: update/.test(c.view().notes[0]));
  await c.refresh(); assert.strictEqual(asked.length, 2, 'recent');
  now += EVERY_MS; old = false; await c.refresh();
  assert.deepStrictEqual(c.view().rows.map((r) => [r.id, r.cost]), [['r/feat/x', 1], ['r@wsl/feat/x', 2]]);
  old = true; await c.refresh(true);
  assert.strictEqual(c.view().rows.length, 2, 'the last known stay');
  assert.ok(changed >= 6 && !c.view().busy);
  console.log('costs checks ok');
})().catch((e) => { console.error(e); process.exit(1); });
