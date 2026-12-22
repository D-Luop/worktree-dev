// Roster sections by board (config.json → `boards`, see boards.rs): repos linked to the same GitHub
// project share one section, split by the project's Status column of each worktree's linked item, in the
// board's own order. Also each branch's own PR, for the merged mark. Read-only towards GitHub.
const fs = require('fs');
const path = require('path');

const ITEM_FILE = '.claude-project-item', COLUMN_FILE = '.claude-board', REVIEW_FILE = '.claude-pr-review';
const COLORS = { GRAY: '#8b949e', BLUE: '#58a6ff', GREEN: '#3fb950', YELLOW: '#d29922', ORANGE: '#db6d28', RED: '#f85149', PINK: '#db61a2', PURPLE: '#a371f7' };
const TTL = { columns: 600e3, status: 45e3, order: 90e3, prs: 45e3 };

function parse(v) {
  const m = String(v || '').trim().match(/^project:([A-Za-z0-9-]+)\/(\d+)$/);
  if (m) return { kind: 'project', owner: m[1], number: +m[2], key: m[1] + '/' + m[2] };
  if (/^project:/.test(v || '')) return null;
  const columns = String(v || '').split(',').map((c) => c.trim()).filter(Boolean);
  return columns.length ? { kind: 'columns', columns } : null;
}
const read = (f) => { try { return fs.readFileSync(f, 'utf8').trim(); } catch { return ''; } };
const isDir = (d) => { try { return fs.statSync(d).isDirectory(); } catch { return false; } };

class Boards {
  // d: { config(): object, exec(cmd, args, opts, cb), home, changed() }
  constructor(d) {
    this.d = d;
    this.cols = {}; this.colors = {}; this.status = {}; this.order = {}; this.prs = {}; this.origins = {}; this.closed = {};
    this.at = {}; this.busy = false;
  }

  // slug → board, with a container folder's board passed on to the clones in it
  config() {
    const cfg = this.d.config() || {}, own = cfg.boards || {}, out = {}, labels = {};
    for (const [slug, v] of Object.entries(own)) { const b = parse(v); if (b) out[slug] = b; }
    for (const slug of Object.keys(own)) {
      const dir = cfg.reposDir && path.join(cfg.reposDir, slug);
      if (!out[slug] || !dir || !isDir(dir) || fs.existsSync(path.join(dir, '.git'))) continue;
      if (out[slug].key) labels[out[slug].key] = slug;
      for (const c of fs.readdirSync(dir)) if (!out[c] && fs.existsSync(path.join(dir, c, '.git'))) out[c] = out[slug];
    }
    const rank = {}; Object.keys(own).forEach((s, i) => { if (out[s]) rank[out[s].key ? 'project:' + out[s].key : s] = Math.min(rank[out[s].key ? 'project:' + out[s].key : s] ?? 1e9, i + 1); });
    const users = {};
    for (const [slug, b] of Object.entries(out)) if (b.key) (users[b.key] = users[b.key] || []).push(slug);
    for (const [k, s] of Object.entries(users)) if (!labels[k]) labels[k] = s.length === 1 ? s[0] : k;
    return { boards: out, labels, rank };
  }

  // rows gain: section, board (column), order, item, pr, merged. → sections: { key: { label, columns, colors, project } }
  // null when no repo has a board (the roster then keeps its plain Ungrouped list)
  decorate(rows) {
    const { boards, labels, rank } = this.config();
    for (const w of rows) {
      const p = this.prs[w.path];
      w.pr = p && p.branch === w.branch ? p.pr : null;
      w.merged = !!(w.pr && w.pr.merged);
    }
    if (!Object.keys(boards).length) return null;
    const sections = {};
    for (const w of rows) {
      const b = boards[w.slug];
      w.item = b && b.key ? read(path.join(w.path, ITEM_FILE)) : '';
      if (!w.peer && fs.existsSync(path.join(w.path, REVIEW_FILE))) { w.section = 'pr-reviews'; sections[w.section] = { label: 'PR reviews' }; continue; }
      w.section = b && b.key ? 'project:' + b.key : w.slug;
      const s = sections[w.section] = sections[w.section] || { label: b && b.key ? labels[b.key] : w.slug };
      if (!b) continue;
      if (b.key) {
        w.board = (w.item && this.status[w.item]) || 'unlinked';
        const o = this.order[b.key]; w.order = o && w.item in o ? o[w.item] : 1e9;
        s.project = b.key; s.url = 'https://github.com/orgs/' + b.owner + '/projects/' + b.number;
      } else {
        const c = read(path.join(w.path, COLUMN_FILE));
        w.board = b.columns.includes(c) ? c : b.columns[0];
        s.columns = b.columns;
      }
    }
    // scratch, then repos with a board in the order they're configured, the rest by name, PR reviews last
    for (const [key, s] of Object.entries(sections)) {
      s.rank = key === 'scratch' ? 0 : key === 'pr-reviews' ? 2e9 : rank[key] || 1e9;
      if (!s.project) continue;
      const present = new Set(rows.filter((r) => r.section === key && r.status !== 'hold').map((r) => r.board));
      const known = this.cols[s.project] || [];
      s.columns = known.filter((c) => present.has(c)).concat([...present].filter((c) => c !== 'unlinked' && !known.includes(c)), present.has('unlinked') ? ['unlinked'] : []);
      s.colors = this.colors[s.project] || {};
    }
    return sections;
  }

  // what a worktree could be linked to: not closed, not someone else's, not linked to another worktree
  pickable(items, rows) {
    const taken = new Set(rows.filter((r) => !r.peer).map((r) => read(path.join(r.path, ITEM_FILE))).filter(Boolean));
    return items.filter((i) => !i.item_id || (!taken.has(i.item_id) && !this.closed[i.item_id] && (i.mine || !(i.assignees || []).length)));
  }

  setColumn(dir, column) { fs.writeFileSync(path.join(dir, COLUMN_FILE), column + '\n'); }
  setItem(dir, id) { const f = path.join(dir, ITEM_FILE); if (id) fs.writeFileSync(f, id + '\n'); else fs.rmSync(f, { force: true }); }

  _gh(owner, query) {
    const dirs = (this.d.config() || {}).ghConfigDirs || {};
    const k = Object.keys(dirs).find((x) => x.toLowerCase() === owner.toLowerCase());
    const env = k ? Object.assign({}, process.env, { GH_CONFIG_DIR: dirs[k].replace(/^~(?=\/)/, this.d.home) }) : process.env;
    return new Promise((res) => this.d.exec('gh', ['api', 'graphql', '-f', 'query=' + query], { timeout: 20000, maxBuffer: 16 * 1024 * 1024, windowsHide: true, env }, (e, out) => {
      try { res(JSON.parse(out).data || null); } catch { res(null); }   // a partial answer (one repo gone) still counts
    }));
  }
  _project(b, body) {
    return this._gh(b.owner, '{repositoryOwner(login:"' + b.owner + '"){... on ProjectV2Owner{projectV2(number:' + b.number + '){' + body + '}}}}')
      .then((d) => d && d.repositoryOwner && d.repositoryOwner.projectV2);
  }
  _due(k, ttl) { if (Date.now() - (this.at[k] || 0) < ttl) return false; this.at[k] = Date.now(); return true; }
  _set(map, k, v) { if (JSON.stringify(map[k]) === JSON.stringify(v)) return false; map[k] = v; return true; }

  // refetch what's stale; calls changed() once if anything differs
  async refresh(rows) {
    if (this.busy) return;
    this.busy = true;
    try { if ((await Promise.all([this._refreshBoards(rows), this._refreshPrs(rows)])).some(Boolean)) this.d.changed(); }
    finally { this.busy = false; }
  }

  async _refreshBoards(rows) {
    const { boards } = this.config();
    const used = {}; for (const r of rows) { const b = boards[r.slug]; if (b && b.key) (used[b.key] = used[b.key] || { b, items: new Set() }).items.add(r.item); }
    const done = await Promise.all(Object.entries(used).map(async ([key, { b, items }]) => {
      let ch = false;
      if (this._due('cols ' + key, TTL.columns)) {
        const p = await this._project(b, 'field(name:"Status"){... on ProjectV2SingleSelectField{options{name color}}}');
        const o = p && p.field && p.field.options;
        if (o) { ch = this._set(this.cols, key, o.map((x) => x.name)) || ch; ch = this._set(this.colors, key, Object.fromEntries(o.map((x) => [x.name, COLORS[x.color] || COLORS.GRAY]))) || ch; }
        else this.at['cols ' + key] = Date.now() - TTL.columns + 60e3;
      }
      const ids = [...items].filter((i) => /^[\w-]+$/.test(i || ''));
      const fresh = ids.some((i) => !(i in this.status));
      if (ids.length && (this._due('status ' + key, TTL.status) || fresh)) {
        const d = await this._gh(b.owner, '{' + ids.map((id, i) => 'i' + i + ':node(id:"' + id + '"){... on ProjectV2Item{fieldValueByName(name:"Status"){... on ProjectV2ItemFieldSingleSelectValue{name}}}}').join(' ') + '}');
        if (d) ids.forEach((id, i) => { const v = d['i' + i]; ch = this._set(this.status, id, (v && v.fieldValueByName && v.fieldValueByName.name) || 'unlinked') || ch; });
      }
      if (this._due('order ' + key, TTL.order)) {
        const all = []; let after = '';
        for (let page = 0; page < 10; page++) {
          const p = await this._project(b, 'items(first:100' + (after && ',after:"' + after + '"') + '){pageInfo{hasNextPage endCursor} nodes{id content{... on Issue{closed} ... on PullRequest{closed}}}}');
          if (!p || !p.items) break;
          for (const n of p.items.nodes) { all.push(n.id); this.closed[n.id] = !!(n.content && n.content.closed); }
          if (!p.items.pageInfo.hasNextPage) break;
          after = p.items.pageInfo.endCursor;
        }
        if (all.length) ch = this._set(this.order, key, Object.fromEntries(all.map((id, i) => [id, i]))) || ch;
      }
      return ch;
    }));
    return done.some(Boolean);
  }

  async _origin(dir) {
    if (dir in this.origins) return this.origins[dir];
    const url = await new Promise((res) => this.d.exec('git', ['-C', dir, 'remote', 'get-url', 'origin'], { timeout: 5000, windowsHide: true }, (e, o) => res(e ? '' : o.trim())));
    const m = url.match(/github\.com[:/]([\w-]+)\/([\w.-]+?)(?:\.git)?$/);
    return (this.origins[dir] = m ? { owner: m[1], name: m[2] } : null);
  }

  // each worktree's own PR: the one whose head is its branch
  async _refreshPrs(rows) {
    if (!this._due('prs', TTL.prs)) return false;
    const by = {};
    for (const r of rows.filter((x) => x.branch && !x.peer && !/^wsl:/.test(x.platform || ''))) { const o = await this._origin(r.path); if (o) (by[o.owner] = by[o.owner] || []).push({ r, o }); }
    const done = await Promise.all(Object.entries(by).map(async ([owner, ws]) => {
      const d = await this._gh(owner, '{' + ws.map(({ r, o }, i) => 'p' + i + ':repository(owner:"' + o.owner + '",name:"' + o.name + '"){pullRequests(headRefName:' + JSON.stringify(r.branch) + ',first:10,orderBy:{field:CREATED_AT,direction:DESC}){nodes{number url state merged}}}').join(' ') + '}');
      let ch = false;
      if (d) ws.forEach(({ r }, i) => {
        const n = (d['p' + i] && d['p' + i].pullRequests.nodes) || [];
        const p = n.find((x) => x.state === 'OPEN') || n.find((x) => x.merged) || n[0];   // a reopened branch's live PR beats an old merged one
        ch = this._set(this.prs, r.path, { branch: r.branch, pr: p ? { number: p.number, url: p.url, state: p.state, merged: !!p.merged } : null }) || ch;
      });
      return ch;
    }));
    return done.some(Boolean);
  }
}
module.exports = { Boards, parse };
