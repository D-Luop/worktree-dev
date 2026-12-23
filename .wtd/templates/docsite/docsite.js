/* docsite: shared behaviour for the documents `wtd docs` serves.
 *
 * Layout helpers (work anywhere, even opened as a file):
 *   tr.expandable + tr.detail[hidden]   click/Enter toggles the detail row
 *   .expand-all (inside .table-wrap)    expands or collapses every row in that table
 *   details.sec / details.more          opened for printing; open sections and rows survive a refresh
 *   [data-copy="<element id>"]          copies that element's text
 *   .filter-bar > button[data-filter]   shows only rows of the next table whose data-tags has that word ("" = all); stacked bars combine
 *   <pre><code>                         syntax highlighted (YAML, SQL, PromQL), unless already highlighted
 *
 * Tracked data (needs the server; falls back to the static HTML when it's unreachable):
 *   <table data-collection="clients">              records live in collection "clients" of this document
 *     <tr data-id="unique">                        one record per row
 *       <td data-field="status"                    value shown from the record, else the HTML text is the default
 *           data-edit="select"                     select | text | textarea | date (omit for read-only)
 *           data-options="To notify|Notified|Ready:add|Blocked:remove">   label[:tone] for select; tones: add, change, remove, muted, progress, purple (colour the option and the cell)
 *   URLs in text/textarea cells show as links titled by the page they open; [label](url) sets the label.
 *
 *   <table data-collection="tasks" data-dynamic>   rows come from the data; add/delete from the page
 *     <template><tr><td data-field="_id"></td><td data-field="owner" data-edit="text"></td>
 *                   <td><button data-delete title="Delete">✕</button></td></tr></template>
 *
 * Script API for custom pages: docsite.list(coll), docsite.patch(coll, id, fields), docsite.remove(coll, id).
 */
(function () {
  'use strict';

  // ---------- layout helpers ----------
  function toggle(row, open) {
    var d = row.nextElementSibling;
    if (!d || !d.classList.contains('detail')) return;
    if (open === undefined) open = d.hidden;
    d.hidden = !open;
    row.setAttribute('aria-expanded', open ? 'true' : 'false');
  }
  document.addEventListener('click', function (e) {
    var row = e.target.closest('tr.expandable');
    if (row && !e.target.closest('a, button, [data-edit], select, input, textarea')) toggle(row);
    var all = e.target.closest('.expand-all');
    if (all) {
      var open = all.textContent === 'Expand all';
      all.parentElement.querySelectorAll('tr.expandable').forEach(function (r) { toggle(r, open); });
      all.textContent = open ? 'Collapse all' : 'Expand all';
    }
    var copy = e.target.closest('[data-copy]');
    if (copy) {
      var el = document.getElementById(copy.getAttribute('data-copy'));
      var label = copy.textContent;
      try {
        navigator.clipboard.writeText(el.innerText.trim()).then(function () {
          copy.textContent = 'Copied'; setTimeout(function () { copy.textContent = label; }, 1200);
        }, function () { copy.textContent = 'Copy failed'; });
      } catch (err) { copy.textContent = 'Copy failed'; }
    }
  });
  document.addEventListener('keydown', function (e) {
    var row = e.target.closest && e.target.closest('tr.expandable');
    if (row && e.target === row && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); toggle(row); }
  });
  // Filter buttons: <div class="filter-bar"><button data-filter="" aria-pressed="true">All</button>
  // <button data-filter="read">Read</button></div> before a table; rows carry data-tags="read ...".
  // Several bars stacked before one table combine: a row shows only if it matches every bar.
  function filterTarget(bar) {
    var n = bar.nextElementSibling;
    while (n && n.classList.contains('filter-bar')) n = n.nextElementSibling;
    return n && (n.tagName === 'TABLE' ? n : n.querySelector('table'));
  }
  document.addEventListener('click', function (e) {
    var btn = e.target.closest('.filter-bar > button[data-filter]');
    if (!btn) return;
    btn.parentElement.querySelectorAll('button[data-filter]').forEach(function (b) { b.setAttribute('aria-pressed', b === btn ? 'true' : 'false'); });
    var table = filterTarget(btn.parentElement);
    if (!table) return;
    var wanted = [];
    for (var p = (table.closest('.table-wrap') || table).previousElementSibling; p && p.classList.contains('filter-bar'); p = p.previousElementSibling) {
      var on = p.querySelector('button[aria-pressed="true"]');
      if (on && on.getAttribute('data-filter')) wanted.push(on.getAttribute('data-filter'));
    }
    table.querySelectorAll('tbody > tr[data-tags]').forEach(function (r) {
      var tags = r.getAttribute('data-tags').split(/\s+/);
      var show = wanted.every(function (t) { return tags.indexOf(t) >= 0; });
      r.hidden = !show;
      var d = r.nextElementSibling;
      if (d && d.classList.contains('detail') && !show) { d.hidden = true; r.setAttribute('aria-expanded', 'false'); }
    });
  });

  // Remember which sections and rows were open, per page, so a refresh keeps them.
  var openKey = 'docsite-open:' + location.pathname, printing = false;
  function openIndexes(list, isOpen) {
    var out = [];
    list.forEach(function (el, i) { if (isOpen(el)) out.push(i); });
    return out;
  }
  function saveOpen() {
    if (printing) return;
    try {
      localStorage.setItem(openKey, JSON.stringify({
        d: openIndexes(document.querySelectorAll('details'), function (d) { return d.open; }),
        r: openIndexes(document.querySelectorAll('tr.expandable'), function (r) { return r.getAttribute('aria-expanded') === 'true'; })
      }));
    } catch (e) { /* storage unavailable */ }
  }
  function restoreOpen() {
    var st;
    try { st = JSON.parse(localStorage.getItem(openKey) || 'null'); } catch (e) { st = null; }
    if (!st) return;
    var ds = document.querySelectorAll('details'), rs = document.querySelectorAll('tr.expandable');
    ds.forEach(function (d) { d.open = false; });
    (st.d || []).forEach(function (i) { if (ds[i]) ds[i].open = true; });
    (st.r || []).forEach(function (i) { if (rs[i]) toggle(rs[i], true); });
  }
  restoreOpen();
  document.addEventListener('toggle', saveOpen, true);
  document.addEventListener('click', function (e) {
    if (e.target.closest('tr.expandable, .expand-all')) saveOpen();
  });
  document.addEventListener('keyup', function (e) {
    if (e.key === 'Enter' || e.key === ' ') saveOpen();
  });

  // Keep tooltips inside the viewport.
  function placeTip(e) {
    var tip = e.target.closest && e.target.closest('.tip');
    var body = tip && tip.querySelector('.tip-body');
    if (!body) return;
    body.style.left = '0px';
    requestAnimationFrame(function () {
      var r = body.getBoundingClientRect(), over = r.right - (document.documentElement.clientWidth - 12);
      if (over > 0) body.style.left = -Math.min(over, tip.getBoundingClientRect().left - 12) + 'px';
    });
  }
  document.addEventListener('mouseover', placeTip);
  document.addEventListener('focusin', placeTip);

  window.addEventListener('beforeprint', function () {
    printing = true;
    document.querySelectorAll('details.sec, details.more').forEach(function (d) { d.open = true; });
  });
  window.addEventListener('afterprint', function () {
    restoreOpen();
    setTimeout(function () { printing = false; }, 0);
  });

  // ---------- syntax highlighting ----------
  var SQL_KW = 'SELECT|FROM|WHERE|AND|OR|NOT|IN|LIKE|AS|GROUP|BY|ORDER|DESC|ASC|LIMIT|WITH|INTERVAL|DAY|JOIN|LEFT|ON|COUNT|TRUNC|CASE|WHEN|THEN|ELSE|END|DISTINCT|HAVING|UNION|ALL|IS|NULL|BETWEEN|INSERT|UPDATE|DELETE|INTO|VALUES|SET';
  var LANGS = {
    yaml: [['com', '#[^\\n]*'], ['key', '^\\s*-?\\s*[A-Za-z_]+(?=:)'], ['key', '(?<=\\{)[A-Za-z_]+(?=:)'],
      ['str', '(?<=[\\[,] )[^,\\]\\n]+|(?<=\\[)[^,\\]\\n]+|(?<=: )[A-Za-z_][\\w./ ]*(?=\\s*(?:#|$))'], ['pun', '[\\[\\]{}]']],
    sql: [['com', '--[^\\n]*'], ['str', "'[^'\\n]*'"], ['kw', '\\b(?:' + SQL_KW + ')\\b'], ['fn', '\\b[A-Za-z_]\\w*(?=\\()'], ['num', '\\b\\d+\\b']],
    prom: [['com', '#[^\\n]*'], ['key', '^[A-Za-z]+(?=:)'], ['kw', '\\b(?:sum|by|rate|increase|avg|max|min|count|without|histogram_quantile)\\b'],
      ['key', '\\b[a-z_]+(?==)'], ['str', '"[^"\\n]*"|(?<==)[^\\s"]+'], ['fn', '\\b[a-z]+_[a-z_]+_total\\b'], ['num', '(?<=\\} )\\d+|\\[\\w+\\]']]
  };
  function esc(t) { return t.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;'); }
  function highlight(text, rules) {
    var names = [], src = rules.map(function (r, i) { names.push(r[0]); return '(' + r[1] + ')'; }).join('|');
    var rx = new RegExp(src, 'gm'), out = '', last = 0, m;
    while ((m = rx.exec(text))) {
      if (m[0] === '') { rx.lastIndex++; continue; }
      var k = 1; while (m[k] === undefined) k++;
      out += esc(text.slice(last, m.index)) + '<span class="tok-' + names[k - 1] + '">' + esc(m[0]) + '</span>';
      last = rx.lastIndex;
    }
    return out + esc(text.slice(last));
  }
  function detect(code, text) {
    var lang = (code.className.match(/language-(\w+)/) || [])[1] || code.getAttribute('data-lang');
    if (lang) return lang === 'promql' ? 'prom' : lang;
    if (/\bSELECT\b/.test(text)) return 'sql';
    if (/^\s*- [A-Za-z_]+:/m.test(text)) return 'yaml';
    if (/\{[a-z_]+=|\b(sum|rate|increase)\(/.test(text)) return 'prom';
    return null;
  }
  document.querySelectorAll('pre > code').forEach(function (code) {
    if (code.querySelector('[class^="tok-"]')) return;
    var text = code.textContent, lang = detect(code, text);
    if (LANGS[lang]) code.innerHTML = highlight(text, LANGS[lang]);
  });

  // ---------- tracked data ----------
  var script = document.currentScript;
  var apiBase = script ? new URL('../_api/', script.src).href : null;
  var collections = {};

  function storageGet(k) { try { return localStorage.getItem(k); } catch (e) { return null; } }
  function userName() { return (storageGet('docsite-user') || '').trim(); }
  function storageSet(k, v) { try { localStorage.setItem(k, v); } catch (e) {} }

  // Edits are signed with the editor's name. Viewing needs none; the first edit asks once
  // (shared by every document on this site, kept in this browser).
  var asking = null;
  function askName(change) {
    if (userName() && !change) return Promise.resolve(userName());
    if (asking) return asking;
    asking = new Promise(function (resolve, reject) {
      var d = document.createElement('dialog');
      d.className = 'docsite-name';
      d.innerHTML = '<form method="dialog" autocomplete="off" data-bwignore="true"><h3>Your name</h3>' +
        '<p class="muted">Saved with your edits so others can see who changed what. Asked once, kept in this browser.</p>' +
        '<input name="docsite_editor" type="text" required maxlength="64" autocomplete="off" spellcheck="false" data-bwignore="true" data-1p-ignore="true" data-lpignore="true" data-form-type="other" aria-label="Your name">' +
        '<div class="docsite-name-actions"><button type="button" class="cancel">Cancel</button><button value="ok" type="submit">Save</button></div></form>';
      document.body.appendChild(d);
      var input = d.querySelector('input');
      input.value = userName();
      d.querySelector('button.cancel').addEventListener('click', function () { d.close('cancel'); });
      d.addEventListener('close', function () {
        var name = input.value.trim();
        d.remove(); asking = null;
        if (d.returnValue === 'ok' && name) { storageSet('docsite-user', name); showName(); resolve(name); }
        else { var err = new Error('a name is needed to edit'); err.noName = true; reject(err); }
      });
      d.showModal(); input.focus();
    });
    return asking;
  }
  function showName() {
    var chip = document.querySelector('.docsite-user-chip');
    if (!chip) {
      chip = document.createElement('button');
      chip.type = 'button'; chip.className = 'docsite-user-chip'; chip.title = 'Change the name saved with your edits';
      chip.addEventListener('click', function () { askName(true).catch(function () {}); });
      document.body.appendChild(chip);
    }
    chip.textContent = userName() ? 'Editing as ' + userName() : 'Editing as: no name (set one)';
    chip.classList.toggle('unnamed', !userName());
  }
  // <meta name="docsite-ask-name" content="no">: this page saves edits without asking (a name already given is still sent).
  var askNames = !document.querySelector('meta[name="docsite-ask-name"][content="no"]');
  if (askNames && document.querySelector('[data-collection]')) showName();

  function url(coll, id) { return apiBase + encodeURIComponent(coll) + (id ? '/' + encodeURIComponent(id) : ''); }
  function req(method, coll, id, body) {
    if (method !== 'GET' && !userName() && askNames) return askName().then(function () { return req(method, coll, id, body); });
    var opts = { method: method, headers: {} };
    if (method !== 'GET') { opts.headers['Content-Type'] = 'application/json'; opts.headers['X-Docsite-User'] = userName(); }
    if (body) opts.body = JSON.stringify(body);
    return fetch(url(coll, id), opts).then(function (r) {
      if (!r.ok) return r.json().catch(function () { return {}; }).then(function (j) { throw new Error(j.error || r.status); });
      return r.status === 204 ? null : r.json();
    });
  }
  var api = {
    list: function (coll) { return req('GET', coll).then(function (j) { return j.items; }); },
    patch: function (coll, id, fields) { return req('PATCH', coll, id, fields).then(function (j) { return j.record; }); },
    remove: function (coll, id) { return req('DELETE', coll, id); }
  };
  window.docsite = api;

  function parseOptions(cell) {
    return (cell.getAttribute('data-options') || '').split('|').filter(Boolean).map(function (o) {
      var i = o.lastIndexOf(':'); return i > 0 ? { label: o.slice(0, i), tone: o.slice(i + 1) } : { label: o, tone: '' };
    });
  }
  // URLs in text cells show as links: a page on this site by its title, a GitHub issue/PR/commit as repo#12, anything
  // else as a short address; [label](url) picks the label. The stored value stays the raw text (data-value).
  var LINK_RX = /\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)|https?:\/\/[^\s<>"]+/g, titles = {};
  function shortUrl(u) {
    var gh = u.hostname === 'github.com' && u.pathname.match(/^\/[^/]+\/([^/]+)\/(issues|pull|commit)\/(\w+)/);
    if (gh) return gh[1] + (gh[2] === 'commit' ? '@' + gh[3].slice(0, 7) : '#' + gh[3]);
    var t = u.hostname.replace(/^www\./, '') + u.pathname.replace(/\/$/, '');
    return t.length > 48 ? t.slice(0, 47) + '…' : t;
  }
  function pageTitle(u) {
    var key = u.origin + u.pathname;
    if (!titles[key]) {
      titles[key] = fetch(key).then(function (r) { return r.ok ? r.text() : ''; }).then(function (html) {
        return new DOMParser().parseFromString(html, 'text/html').title.trim();
      }).catch(function () { return ''; });
    }
    return titles[key];
  }
  function cellLink(href, label) {
    var a = document.createElement('a'), u;
    try { u = new URL(href); } catch (e) { return document.createTextNode(label || href); }
    a.className = 'cell-link'; a.href = u.href; a.target = '_blank'; a.rel = 'noopener'; a.title = href;
    a.textContent = label || shortUrl(u);
    if (!label && u.origin === location.origin) {
      var slug = u.pathname.split('/').filter(Boolean).pop();
      if (slug) a.textContent = slug.replace(/\.html$/, '').replace(/[-_]+/g, ' ');
      pageTitle(u).then(function (t) { if (t) a.textContent = t; });
    }
    return a;
  }
  function renderText(cell, v) {
    cell.textContent = '';
    var last = 0;
    v.replace(LINK_RX, function (m, label, labelled, at) {
      var href = labelled || m.replace(/[.,;:!?)\]]+$/, '');
      cell.appendChild(document.createTextNode(v.slice(last, at)));
      cell.appendChild(cellLink(href, label));
      last = at + (labelled ? m.length : href.length);
    });
    cell.appendChild(document.createTextNode(v.slice(last)));
  }
  function render(cell, value) {
    if (!cell.hasAttribute('data-default')) cell.setAttribute('data-default', cell.textContent.trim());
    var v = value === undefined || value === null ? cell.getAttribute('data-default') : String(value);
    if (/https?:\/\//.test(v) && /^text/.test(cell.getAttribute('data-edit') || '')) renderText(cell, v); else cell.textContent = v;
    cell.setAttribute('data-value', v);
    cell.className = cell.className.replace(/\btone-\w+\b/g, '').trim();
    var opt = parseOptions(cell).filter(function (o) { return o.label === v; })[0];
    if (opt && opt.tone) cell.classList.add('tone-' + opt.tone);
  }
  function stamp(row, rec) {
    if (rec && rec._updated) row.title = 'Updated ' + new Date(rec._updated).toLocaleString() + (rec._by ? ' by ' + rec._by : '');
  }
  function fillRow(row, rec) {
    row.querySelectorAll('[data-field]').forEach(function (cell) {
      if (cell.classList.contains('editing')) return;
      var f = cell.getAttribute('data-field');
      render(cell, f === '_id' ? row.getAttribute('data-id') : rec && rec[f]);
    });
    stamp(row, rec);
  }

  // Modals (<dialog>) close on a click outside them.
  document.addEventListener('click', function (e) {
    var d = e.target;
    if (!(d instanceof HTMLDialogElement) || !d.open) return;
    var r = d.getBoundingClientRect();
    if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) d.close();
  });

  window.docsiteGridNav = true;
  // Arrow keys move between editable cells like a spreadsheet; Enter (or F2) edits the focused cell, and Enter or
  // Escape in the editor returns to the cell.
  (function () {
    function visible(el) { return !!(el.offsetWidth || el.offsetHeight || el.getClientRects().length); }
    function cellsOf(row) { return Array.prototype.filter.call(row.querySelectorAll('[data-edit]'), function (c) { return c.closest('tr') === row && visible(c); }); }
    function prep(scope) {
      (scope || document).querySelectorAll('[data-edit]:not([tabindex])').forEach(function (c) { c.tabIndex = 0; });
    }
    function go(cell) { if (!cell) return; prep(cell.closest('table')); cell.focus({ preventScroll: true }); cell.scrollIntoView({ block: 'nearest', inline: 'nearest' }); }
    function move(cell, key) {
      var row = cell.closest('tr'), cells = cellsOf(row), i = cells.indexOf(cell);
      if (key === 'ArrowLeft') return go(cells[i - 1]);
      if (key === 'ArrowRight') return go(cells[i + 1]);
      var field = cell.getAttribute('data-field'), r = row;
      for (;;) {
        r = key === 'ArrowUp' ? r.previousElementSibling : r.nextElementSibling;
        if (!r) return;
        if (!visible(r)) continue;
        var next = cellsOf(r).filter(function (c) { return c.getAttribute('data-field') === field; })[0];
        if (next) return go(next);
      }
    }
    document.addEventListener('keydown', function (e) {
      var t = e.target;
      if (!t || !t.matches) return;
      if (t.matches('[data-edit]') && !t.classList.contains('editing')) {
        if (/^Arrow(Up|Down|Left|Right)$/.test(e.key)) { e.preventDefault(); move(t, e.key); }
        else if (e.key === 'Enter' || e.key === 'F2') { e.preventDefault(); t.click(); }
        return;
      }
      var cell = t.closest && t.closest('[data-edit].editing');
      if (cell && (e.key === 'Escape' || (e.key === 'Enter' && !e.ctrlKey && !e.metaKey && !(e.shiftKey && t.tagName === 'TEXTAREA')))) {
        setTimeout(function () { go(cell); }, 0);
      }
    }, true);
    document.addEventListener('change', function (e) {
      var cell = e.target.closest && e.target.closest('[data-edit]');
      if (cell && e.target.tagName === 'SELECT') setTimeout(function () { go(cell); }, 0);
    });
    document.addEventListener('mousedown', function (e) { var c = e.target.closest && e.target.closest('[data-edit]'); if (c) prep(c.closest('table')); });
    // Ctrl+C / Ctrl+V on a focused cell (not editing) copy its value or paste over it, like a spreadsheet.
    function cellValue(c) {
      if (c.hasAttribute('data-value')) return c.getAttribute('data-value');
      var copy = c.cloneNode(true);
      copy.querySelectorAll('.issue-actions, button, input').forEach(function (x) { x.remove(); });
      return copy.textContent.trim();
    }
    document.addEventListener('copy', function (e) {
      var c = document.activeElement;
      if (!c || !c.matches || !c.matches('[data-edit]') || c.classList.contains('editing')) return;
      if (String(window.getSelection())) return;   // a real text selection copies as usual
      e.clipboardData.setData('text/plain', cellValue(c));
      e.preventDefault();
      c.classList.add('copied'); setTimeout(function () { c.classList.remove('copied'); }, 400);
    });
    document.addEventListener('paste', function (e) {
      var c = document.activeElement;
      if (!c || !c.matches || !c.matches('[data-edit]') || c.classList.contains('editing')) return;
      var text = e.clipboardData.getData('text/plain');
      e.preventDefault();
      if (c.getAttribute('data-edit') !== 'textarea') text = text.replace(/\s*\n\s*/g, ' ').trim();
      c.click();                                   // open the editor, set the value, save
      var input = c.querySelector('select, input, textarea');
      if (!input) return;
      if (input.tagName === 'SELECT') {
        var opt = Array.prototype.filter.call(input.options, function (o) { return o.value.toLowerCase() === text.trim().toLowerCase(); })[0];
        if (!opt) { input.blur(); setTimeout(function () { c.focus(); }, 0); return; }
        input.value = opt.value;
        input.dispatchEvent(new Event('change', { bubbles: true }));
      } else {
        input.value = text;
        input.blur();
      }
      setTimeout(function () { if (!c.hasAttribute('tabindex')) c.tabIndex = 0; c.focus({ preventScroll: true }); }, 0);
    });
    if (document.readyState !== 'loading') prep(); else document.addEventListener('DOMContentLoaded', function () { prep(); });
  })();

  function startEdit(cell) {
    if (cell.classList.contains('editing') || document.body.classList.contains('docsite-offline')) return;
    var row = cell.closest('[data-id]'), table = cell.closest('[data-collection]');
    var kind = cell.getAttribute('data-edit'), old = cell.getAttribute('data-value') || cell.textContent.trim();
    var input;
    if (kind === 'select') {
      input = document.createElement('select');
      // A blank first choice: clears the value, and opening an empty cell doesn't quietly pick the first option.
      var none = new Option('—', ''); none.selected = !old; none.className = 'select-none'; input.add(none);
      var opts = parseOptions(cell);
      opts.forEach(function (o) {
        var op = new Option(o.label, o.label); op.selected = o.label === old;
        if (o.tone) op.className = 'tone-' + o.tone;
        input.add(op);
      });
      // The closed select shows the picked option's colour too.
      var toneSelect = function () {
        input.className = input.className.replace(/\btone-\w+\b/g, '').trim();
        var o = opts.filter(function (x) { return x.label === input.value; })[0];
        if (o && o.tone) input.classList.add('tone-' + o.tone);
      };
      input.addEventListener('change', toneSelect); toneSelect();
    } else {
      input = document.createElement(kind === 'textarea' ? 'textarea' : 'input');
      if (kind === 'date') input.type = 'date';
      input.value = old;
    }
    // Keep the cell's content, hidden, so the column keeps its width; the input sits over it.
    var ghost = document.createElement('span');
    ghost.className = 'edit-ghost';
    while (cell.firstChild) ghost.appendChild(cell.firstChild);
    if (!ghost.textContent.trim()) ghost.textContent = '\u00a0';
    cell.classList.add('editing');
    cell.appendChild(ghost);
    cell.appendChild(input);
    input.focus();
    var done = false;
    function finish(save) {
      if (done) return; done = true;
      cell.classList.remove('editing');
      var v = input.value;
      if (!save || v === old) { render(cell, old); return; }
      render(cell, v);
      cell.classList.add('saving');
      var fields = {}; fields[cell.getAttribute('data-field')] = v;
      api.patch(table.getAttribute('data-collection'), row.getAttribute('data-id'), fields).then(function (rec) {
        cell.classList.remove('saving', 'save-error');
        stamp(row, rec);
      }, function (err) {
        cell.classList.remove('saving');
        if (err.noName) { render(cell, old); return; }   // cancelled the name box: just undo
        cell.classList.add('save-error');
        cell.title = 'Not saved: ' + err.message;
        render(cell, old);
      });
    }
    input.addEventListener('change', function () { if (kind === 'select') finish(true); });
    input.addEventListener('blur', function () { finish(true); });
    input.addEventListener('keydown', function (e) {
      if (e.key === 'Escape') finish(false);
      if (e.key !== 'Enter') return;
      if (!e.shiftKey || kind !== 'textarea') { e.preventDefault(); finish(true); input.blur(); }
    });
  }
  document.addEventListener('click', function (e) {
    var cell = e.target.closest('[data-edit]');
    if (cell && !e.target.closest('select, input, textarea, a')) startEdit(cell);
    var del = e.target.closest('[data-delete]');
    if (del) {
      var row = del.closest('[data-id]'), table = del.closest('[data-collection]');
      if (!window.confirm('Delete "' + row.getAttribute('data-id') + '"?')) return;
      api.remove(table.getAttribute('data-collection'), row.getAttribute('data-id')).then(function () { row.remove(); },
        function (err) { window.alert('Not deleted: ' + err.message); });
    }
    var add = e.target.closest('[data-add]');
    if (add) {
      var t = add.closest('.table-wrap, section, main').querySelector('[data-collection="' + add.getAttribute('data-add') + '"]');
      var id = (window.prompt('New row ID (letters, numbers, - _ .):') || '').trim();
      if (!id) return;
      api.patch(t.getAttribute('data-collection'), id, { created: new Date().toISOString().slice(0, 10) })
        .then(function (rec) { var items = {}; items[id] = rec; syncDynamic(t, Object.assign({}, collections[t.getAttribute('data-collection')] || {}, items)); },
          function (err) { window.alert('Not added: ' + err.message); });
    }
  });

  function syncDynamic(table, items) {
    collections[table.getAttribute('data-collection')] = items;
    var tpl = table.querySelector('template'), body = table.tBodies[0] || table.appendChild(document.createElement('tbody'));
    var ids = Object.keys(items).sort(function (a, b) { return (items[a]._created || '').localeCompare(items[b]._created || '') || a.localeCompare(b); });
    var existing = {};
    body.querySelectorAll('tr[data-id]').forEach(function (r) { existing[r.getAttribute('data-id')] = r; });
    ids.forEach(function (id) {
      var row = existing[id];
      if (!row) { row = tpl.content.firstElementChild.cloneNode(true); row.setAttribute('data-id', id); body.appendChild(row); }
      fillRow(row, items[id]);
      delete existing[id];
    });
    Object.keys(existing).forEach(function (id) { existing[id].remove(); });
  }

  function refresh() {
    var tables = document.querySelectorAll('[data-collection]');
    var names = {};
    tables.forEach(function (t) { names[t.getAttribute('data-collection')] = true; });
    return Promise.all(Object.keys(names).map(function (coll) {
      return api.list(coll).then(function (items) {
        collections[coll] = items;
        document.querySelectorAll('[data-collection="' + coll + '"]').forEach(function (t) {
          if (t.hasAttribute('data-dynamic')) syncDynamic(t, items);
          else t.querySelectorAll('[data-id]').forEach(function (row) { fillRow(row, items[row.getAttribute('data-id')]); });
        });
      });
    }));
  }

  if (document.querySelector('[data-collection]')) {
    document.querySelectorAll('[data-collection] [data-field]').forEach(function (c) { render(c, undefined); });
    if (!apiBase || location.protocol === 'file:') {
      document.body.classList.add('docsite-offline');
    } else {
      refresh().catch(function () { document.body.classList.add('docsite-offline'); });
      setInterval(function () { if (!document.hidden) refresh().catch(function () {}); }, 30000);
    }
  }
})();
