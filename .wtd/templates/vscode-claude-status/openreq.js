// "Open this session" from the tray or `wtd open` (frontend.rs): a file in .wtd/state/open, taken by the
// window that has the dev root itself open. A vscode:// link would go to whichever window was used last.

const fs = require('fs');
const path = require('path');

const FRESH_MS = 60000;   // older: nobody is waiting for it any more

const norm = (p) => { const s = path.resolve(p); return process.platform === 'win32' ? s.toLowerCase() : s; };
const hasFolder = (folders, dev) => folders.some((f) => norm(f) === norm(dev));

// The waiting requests, each handed to one window only: whoever deletes the file has it.
function take(dir, now) {
  let names = [];
  try { names = fs.readdirSync(dir).filter((n) => n.endsWith('.json')).sort(); } catch {}
  const out = [];
  for (const n of names) {
    const fp = path.join(dir, n);
    let r = null;
    try { r = JSON.parse(fs.readFileSync(fp, 'utf8')); } catch {}
    try { fs.unlinkSync(fp); } catch { continue; }
    if (r && Math.abs(now - r.at * 1000) < FRESH_MS) out.push(r);
  }
  return out;
}

// mine(): is this the window for it? · open(request) → stop()
function watch(dir, mine, open) {
  let w = null, soon = null;
  const look = () => { soon = null; if (mine()) for (const r of take(dir, Date.now())) open(r); };
  const arm = () => {
    if (w) return;
    try {
      fs.mkdirSync(dir, { recursive: true });
      const x = fs.watch(dir, () => { if (!soon) soon = setTimeout(look, 30); });
      x.on('error', () => { try { x.close(); } catch {} if (w === x) w = null; });
      w = x;
    } catch {}
    look();   // written before we were watching, e.g. by the click that started this window
  };
  arm();
  const again = setInterval(arm, 30000);
  return () => { clearInterval(again); clearTimeout(soon); if (w) try { w.close(); } catch {} };
}

module.exports = { hasFolder, take, watch };
