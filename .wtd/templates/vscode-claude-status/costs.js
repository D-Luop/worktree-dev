// What each worktree's sessions cost, from `wtd tokens --json`: asked for every few minutes while the
// sidebar or the Resources page is on screen. A peer's worktrees are asked of the peer.
const EVERY_MS = 5 * 60 * 1000;

// a peer's `app/feat/x` is our `app@peer/feat/x`
const peerId = (id, peer) => { const i = id.indexOf('/'); return i < 0 ? id : id.slice(0, i) + '@' + peer + id.slice(i); };

class Costs {
  // deps: { json(args) → Promise, peers() → names of the connected ones, changed(), now() }
  constructor(deps) { this.d = Object.assign({ now: Date.now }, deps); this.rows = null; this.notes = []; this.at = 0; this.busy = null; }

  view() { return { rows: this.rows, notes: this.notes, at: this.at, busy: !!this.busy }; }

  // `now`: even if the numbers are recent
  refresh(now) {
    if (this.busy) return this.busy;
    if (!now && this.d.now() - this.at < EVERY_MS) return Promise.resolve();
    this.busy = this._load().catch(() => {}).then(() => { this.busy = null; this.at = this.d.now(); this.d.changed(); });
    this.d.changed();
    return this.busy;
  }

  async _load() {
    const ask = ['tokens', '--all', '--json'], notes = [];
    const get = async (peer) => {
      try {
        const r = await this.d.json(peer ? ['peer', 'run', peer, '--'].concat(ask) : ask);
        if (!r || !Array.isArray(r.worktrees)) throw new Error('needs a newer wtd');
        return r.worktrees.map((w) => (peer ? Object.assign(w, { id: peerId(w.id, peer) }) : w));
      } catch (e) {
        // an older wtd prints a table instead of JSON
        const why = e instanceof SyntaxError ? 'update WorkTreeDev there to see its costs' : e.message;
        notes.push((peer || 'This computer') + ': ' + why);
        const mine = (w) => (peer ? w.id.split('/')[0].endsWith('@' + peer) : !w.id.split('/')[0].includes('@'));
        return (this.rows || []).filter(mine);   // the last known
      }
    };
    const all = await Promise.all([get('')].concat(this.d.peers().map(get)));
    this.rows = all.flat(); this.notes = notes;
  }
}

module.exports = { Costs, peerId, EVERY_MS };
