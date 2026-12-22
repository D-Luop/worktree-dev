// Board grouping, against a fake gh. Run by build-vsix.py.
const assert = require('assert'), fs = require('fs'), os = require('os'), path = require('path');
const { Boards, parse } = require('./boards.js');
assert.deepStrictEqual(parse('a, b,'), { kind: 'columns', columns: ['a', 'b'] });
assert.strictEqual(parse('project:x"/1'), null);
const t = fs.mkdtempSync(path.join(os.tmpdir(), 'wtd-boards-'));
const wt = (slug, name, files) => { const d = path.join(t, slug, name); fs.mkdirSync(d, { recursive: true }); for (const f in files || {}) fs.writeFileSync(path.join(d, f), files[f]); return { id: slug + '/' + name, slug, name, path: d, branch: name, status: '' }; };
for (const r of ['group/api', 'group/web']) fs.mkdirSync(path.join(t, 'src', r, '.git'), { recursive: true });
const calls = [];
const exec = (cmd, args, opts, cb) => {
  if (cmd === 'git') return cb(null, args[1].includes('api') ? 'git@github.com:acme/api.git' : '/local');
  const q = args[3]; calls.push({ q, dir: opts.env.GH_CONFIG_DIR });
  const P = (v) => JSON.stringify({ data: { repositoryOwner: { projectV2: v } } });
  if (q.includes('field(name:"Status"){... on ProjectV2SingleSelectField')) return cb(null, P({ field: { options: [{ name: 'Todo', color: 'GRAY' }, { name: 'Doing', color: 'BLUE' }, { name: 'Done', color: 'GREEN' }] } }));
  if (q.includes('items(first')) return cb(null, P({ items: { pageInfo: { hasNextPage: false }, nodes: [{ id: 'I2' }, { id: 'I1' }, { id: 'I8', content: { closed: true } }] } }));
  if (q.includes('node(id')) return cb(null, JSON.stringify({ data: Object.fromEntries([...q.matchAll(/(i\d+):node\(id:"(\w+)"/g)].map((m) => [m[1], { fieldValueByName: { name: m[2] === 'I3' ? 'Todo' : 'Doing' } }])) }));
  cb(new Error('partial'), JSON.stringify({ data: Object.fromEntries([...q.matchAll(/(p\d+):repository/g)].map((m) => [m[1], m[1] === 'p0' ? { pullRequests: { nodes: [{ number: 7, url: 'u', state: 'MERGED', merged: true }] } } : null])) }));
};
const cfg = { reposDir: path.join(t, 'src'), boards: { group: 'project:acme/4', own: 'todo,doing' }, ghConfigDirs: { ACME: '~/gh2' } };
let changed = 0;
const b = new Boards({ config: () => cfg, exec, home: '/h', changed: () => changed++ });
(async () => {
  const rows = () => [wt('api', 'one', { '.claude-project-item': 'I1' }), wt('web', 'two', { '.claude-project-item': 'I2' }), wt('api', 'three', { '.claude-project-item': 'I3' }), wt('api', 'four'),
    wt('own', 'five', { '.claude-board': 'doing' }), wt('other', 'six'), wt('api', 'rev', { '.claude-pr-review': 'x' })];
  let r = rows(); b.decorate(r); await b.refresh(r); assert.strictEqual(changed, 1);
  r = rows(); const s = b.decorate(r);
  assert.deepStrictEqual(Object.keys(s).sort(), ['other', 'own', 'pr-reviews', 'project:acme/4']);
  assert.strictEqual(s['project:acme/4'].label, 'group');
  assert.deepStrictEqual(s['project:acme/4'].columns, ['Todo', 'Doing', 'unlinked']);
  assert.deepStrictEqual(r.map((w) => w.board), ['Doing', 'Doing', 'Todo', 'unlinked', 'doing', undefined, undefined]);
  assert(r[1].order < r[0].order, 'board order');
  assert(r[0].merged && !r[1].merged);
  assert(calls.every((c) => c.dir === '/h/gh2'), 'the owner’s own gh login');
  assert(s['project:acme/4'].rank < s.own.rank && s.own.rank < s.other.rank && s.other.rank < s['pr-reviews'].rank);
  assert.deepStrictEqual(b.pickable([{ item_id: 'I1' }, { item_id: 'I8' }, { item_id: 'I9', assignees: ['x'] }, { item_id: 'I7', assignees: ['me'], mine: true }, { item_id: 'I6' }, { number: 1, assignees: ['x'] }], r).map((i) => i.item_id), ['I7', 'I6', undefined]);
  const n = calls.length; await b.refresh(r); assert.strictEqual(calls.length, n, 'cached'); assert.strictEqual(changed, 1);
  assert.strictEqual(new Boards({ config: () => ({}) }).decorate(r), null);
  fs.rmSync(t, { recursive: true }); console.log('boards: ok');
})().catch((e) => { console.error(e); process.exit(1); });
