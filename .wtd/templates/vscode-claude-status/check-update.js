// Node checks for the Update button's choices (settings.js, updSetup), with a stubbed vscode.
const assert = require('assert');
const { SettingsPanel } = require('./settings.js');

async function press({ hosted = 1, pick, result, toast }) {
  const log = [];
  const p = Object.create(SettingsPanel.prototype);
  p.d = { daemon: { wts: new Map([['a', { hosted: hosted > 0 }]]) }, vscode: {
    window: { showWarningMessage: async (t, o, ...b) => { log.push('ask ' + b.join('|')); p.detail = o.detail; return pick; }, showInformationMessage: async () => { log.push('toast'); return toast; }, showErrorMessage: () => {} },
    commands: { executeCommand: (c) => log.push(c.split('.').pop()) } } };
  p.post = (m) => { if (m.cancelled) log.push('cancelled'); }; p.reload = () => {};
  p.wtd = async (a) => { log.push(a.join(' ')); if (result instanceof Error) throw result; return result; };
  await p._onMsg({ op: 'updSetup', key: 'upd' });
  return { log: log.slice(1).join(', '), ask: log[0], detail: p.detail };
}
(async () => {
  const ok = { updated: '2', peers: [{ name: 'u', ok: true }] }, half = { updated: '2', peers: [{ name: 'u', ok: false }] };
  let r = await press({ pick: 'Update and reload', result: ok });
  assert.strictEqual(r.ask, 'ask Update and reload|Update'); assert(/^1 agent session will restart/.test(r.detail));
  assert.strictEqual(r.log, 'update setup, reloadWindow', 'reloads without asking again');
  assert(/^No agent sessions/.test((await press({ hosted: 0, pick: undefined })).detail));
  assert.strictEqual((await press({ pick: undefined })).log, 'cancelled');
  assert.strictEqual((await press({ pick: 'Update', result: ok })).log, 'update setup, toast');
  assert.strictEqual((await press({ pick: 'Update', result: ok, toast: 'Reload window' })).log, 'update setup, toast, reloadWindow');
  assert.strictEqual((await press({ pick: 'Update and reload', result: half })).log, 'update setup, toast', 'a failure stays on screen');
  assert.strictEqual((await press({ pick: 'Update and reload', result: { peers: [] } })).log, 'update setup', 'nothing new here');
  assert.strictEqual((await press({ pick: 'Update and reload', result: new Error('x') })).log, 'update setup');
  console.log('update: ok');
})().catch((e) => { console.error(e); process.exit(1); });
