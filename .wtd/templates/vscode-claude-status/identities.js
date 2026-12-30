// Settings → Identities: which git email, owners and logins belong together, and where every repo stands.
// Self-contained: settings.js calls onMsg/load on the extension side and injects pageScript() into its page.
// Everything goes through `wtd identity …`.

const cp = require('child_process');

// `check` exits 1 when it finds problems, with its answer on stdout all the same
function check(exe) {
  return new Promise((resolve) => {
    cp.execFile(exe, ['identity', 'check', '--json'], { windowsHide: true, maxBuffer: 1 << 24 }, (e, out, err) => {
      try { resolve(JSON.parse(out.trim().split('\n').pop())); }
      catch { resolve({ error: (err || (e && e.message) || 'check failed').trim() }); }
    });
  });
}

// panel: { wtd(args), post(msg), exe() }
async function load(panel) {
  let data;
  try { data = await panel.wtd(['identity', 'ls', '--json']); } catch (e) { data = { error: e.message }; }
  panel.post({ type: 'identities', data: data || {}, checking: !!(data && (data.identities || []).length) });
  if (data && (data.identities || []).length) panel.post({ type: 'identities', check: await check(panel.exe()) });
}

function args(m) {
  if (m.what === 'rm') return ['identity', 'rm', m.name];
  if (m.what === 'strict') return ['identity', 'strict', m.on ? 'on' : 'off'];
  if (m.what === 'detect') return ['identity', 'detect'].concat(m.apply ? ['--apply'] : []);
  const f = m.form;
  return ['identity', 'set', f.name, '--email', f.email || '', '--owners', f.owners || '', '--ssh-key', f.sshKey || '',
    '--gh-config-dir', f.ghConfigDir || '', '--claude-account', f.claudeAccount || ''];
}

async function onMsg(panel, m, confirmRm) {
  if (m.what === 'check') return load(panel);
  if (m.what === 'rm' && !(await confirmRm(m.name))) return;
  try {
    const result = await panel.wtd(args(m));
    panel.post({ type: 'identities', done: m.what, result });
    if (m.what !== 'detect' || m.apply) await load(panel);
  } catch (e) { panel.post({ type: 'identities', done: m.what, error: e.message }); }
}

// Runs in the page. Uses the page's esc, ico, send and render; keeps its own state and handles its own events.
function page(esc, ico, send, render, accounts) {
  const st = { ids: [], strict: false, rows: null, open: null, form: null, error: '', found: null, checking: false, all: false };
  const field = (k, label, help, ph) => '<div class="row"><label class="k">' + label + '</label><div class="v"><input type="text" id="id-' + k + '" data-idf="' + k + '" value="' + esc(st.form[k] || '') + '" placeholder="' + esc(ph) + '">'
    + (help ? '<div class="help">' + help + '</div>' : '') + '</div></div>';
  function form(isNew) {
    const own = st.form.claudeAccount || '', names = accounts();
    if (own && !names.includes(own)) names.push(own);
    return '<div class="body">' + (isNew ? field('name', 'Name', '', 'e.g. personal') : '')
      + field('email', 'Email', 'What commits in its repos carry, as author and committer.', 'you@example.com')
      + field('owners', 'Owners', 'Comma-separated: a login or organization, optionally with the host, or a whole host.', 'my-login, bitbucket.org/my-team')
      + field('sshKey', 'SSH key', 'Optional. Sessions fetch and push with this key only.', '~/.ssh/id_personal')
      + field('ghConfigDir', 'gh login folder', 'Optional. The <span class="mono">GH_CONFIG_DIR</span> its sessions use.', '~/.config/gh-personal')
      + '<div class="row"><label class="k">Claude account</label><div class="v"><select data-idf="claudeAccount"><option value="">Any</option>'
      + names.map((n) => '<option' + (n === own ? ' selected' : '') + '>' + esc(n) + '</option>').join('') + '</select><div class="help">A session on another account asks first.</div></div></div>'
      + (st.error ? '<div class="note err">' + ico('error') + '<div>' + esc(st.error) + '</div></div>' : '')
      + '<div style="display:flex;gap:6px"><button class="primary" data-id="save">' + ico('save') + 'Save</button><button class="secondary" data-id="cancel">Cancel</button></div></div>';
  }
  function card(i) {
    const open = st.open === i.name, n = esc(i.name);
    const extra = [i.sshKey && 'key ' + i.sshKey, i.ghConfigDir && 'gh ' + i.ghConfigDir, i.claudeAccount && 'Claude ' + i.claudeAccount].filter(Boolean).join(' · ');
    return '<div class="card"><div class="hd"><div class="ico">' + ico('person') + '</div><div class="main"><div class="name">' + n + '<span class="chip">' + esc(i.email) + '</span></div>'
      + '<div class="sub">' + (esc((i.owners || []).join(', ')) || 'no owners yet, so it guards nothing') + (extra ? ' · ' + esc(extra) : '') + '</div></div><div class="acts">'
      + '<button class="icon" title="Edit" data-id="edit" data-n="' + n + '">' + ico('edit') + '</button><button class="icon danger" title="Remove" data-id="rm" data-n="' + n + '">' + ico('trash') + '</button></div></div>'
      + (open ? form(false) : '') + '</div>';
  }
  function table() {
    if (!st.ids.length) return '';
    const c = st.rows, td = (x) => '<td style="padding:4px 12px 4px 0;vertical-align:top">' + x + '</td>';
    const again = ' <a data-id="check">' + ico(st.checking ? 'loading' : 'refresh', st.checking ? 'spin' : '') + ' Check again</a>';
    const title = '<h3>Where every repo stands' + again + '</h3>';
    let h = title;
    if (!c) return h + '<div class="muted">Checking…</div>';
    if (c.error) return h + '<div class="note err">' + ico('error') + '<div>' + esc(c.error) + '</div></div>';
    h += '<div style="overflow-x:auto"><table style="border-collapse:collapse;font-size:12px"><tr class="muted">' + ['Repo', 'Owner', 'Identity', 'Commits as', 'gh login', 'Claude', 'Guarded'].map(td).join('') + '</tr>';
    const rows = c.rows || [], bad = rows.filter((r) => (r.problems || []).length), fine = rows.length - bad.length, fold = fine > 3;
    for (const r of fold && !st.all ? bad : bad.concat(rows.filter((r) => !(r.problems || []).length))) {
      h += '<tr>' + [ico((r.problems || []).length ? 'warning' : 'pass') + ' ' + esc(r.id), esc(r.owner), esc(r.identity || '–'), esc(r.email), esc(r.gh), esc(r.claude), esc(r.guarded)].map(td).join('') + '</tr>'
        + (r.problems || []).map((p) => '<tr><td colspan="7" style="padding:0 0 6px 20px"><span class="muted">' + esc(p) + '</span></td></tr>').join('');
    }
    if (fold && !st.all && !bad.length) h = title;
    else h += '</table></div>';
    return h + (fold ? '<div style="margin:8px 0"><a data-id="all">' + ico(st.all ? 'chevron-down' : 'chevron-right') + ' ' + fine + ' repos with nothing to fix</a></div>' : '');
  }
  function found() {
    const f = st.found; if (!f) return '';
    const ids = f.identities || [];
    return '<div class="note">' + ico('search') + '<div>' + (ids.length ? ids.map((i) => '<b>' + esc(i.name) + '</b> ' + esc(i.email) + ': ' + esc((i.owners || []).join(', '))).join('<br>') : 'Nothing new found.')
      + (f.notes || []).map((n) => '<div class="help">' + esc(n) + '</div>').join('')
      + (ids.length ? '<div style="margin-top:8px"><button class="primary" data-id="apply">Add ' + (ids.length === 1 ? 'it' : 'these') + '</button></div>' : '') + '</div></div>';
  }
  function html() {
    return st.ids.map(card).join('') + (st.open === '+' ? '<div class="card">' + form(true) + '</div>' : '')
      + (st.error && !st.open ? '<div class="note err">' + ico('error') + '<div>' + esc(st.error) + '</div></div>' : '') + found()
      + '<div style="display:flex;gap:6px;align-items:center"><button class="secondary" data-id="add">' + ico('add') + 'Add an identity</button><button class="secondary" data-id="detect">' + ico('search') + 'Find mine</button></div>'
      + (st.ids.length ? '<label class="toggle" style="margin-top:12px"><input type="checkbox" data-id="strict"' + (st.strict ? ' checked' : '') + '> Refuse repos whose owner has no identity (off: a note)</label>' : '') + table();
  }
  document.addEventListener('input', (e) => { const k = e.target.dataset.idf; if (k && st.form) st.form[k] = e.target.value; });
  document.addEventListener('click', (e) => {
    const b = e.target.closest('[data-id]'); if (!b) return;
    const a = b.dataset.id, n = b.dataset.n;
    if (a === 'strict') return send({ op: 'identity', what: 'strict', on: b.checked });
    if (a === 'add') { st.open = '+'; st.form = {}; }
    else if (a === 'edit') { const i = st.ids.find((x) => x.name === n); st.open = st.open === n ? null : n; st.form = Object.assign({}, i, { owners: (i.owners || []).join(', ') }); }
    else if (a === 'cancel') st.open = null;
    else if (a === 'all') st.all = !st.all;
    else if (a === 'rm') return send({ op: 'identity', what: 'rm', name: n });
    else if (a === 'save') return send({ op: 'identity', what: 'set', form: st.form });
    else if (a === 'check') { st.checking = true; send({ op: 'identity', what: 'check' }); }
    else if (a === 'detect' || a === 'apply') send({ op: 'identity', what: 'detect', apply: a === 'apply' });
    st.error = ''; render();
  });
  window.addEventListener('message', (e) => {
    const m = e.data; if (!m || m.type !== 'identities') return;
    if (m.data) { st.ids = m.data.identities || []; st.strict = !!m.data.strict; if (m.data.error) st.error = m.data.error; st.checking = !!m.checking; }
    if (m.check) { st.rows = m.check; st.checking = false; }
    if (m.done) {
      st.error = m.error || '';
      if (!m.error && m.done === 'set') { st.open = null; st.found = null; }
      if (!m.error && m.done === 'detect') st.found = m.result && m.result.saved ? null : m.result;
    }
    render();
  });
  return html;
}

module.exports = { load, onMsg, args, pageScript: () => '(' + page.toString() + ')' };
