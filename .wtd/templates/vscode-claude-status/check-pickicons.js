// New Session icons and colours. Run by build-vsix.py.
const assert = require('assert');
const pi = require('./pickicons.js');

for (const s of Object.keys(pi.SHAPES)) for (const c of Object.keys(pi.COLORS)) {
  const i = pi.icon(s, c), svg = Buffer.from(i.dark.split('base64,')[1], 'base64').toString();
  assert.ok(svg.startsWith('<svg ') && svg.endsWith('</svg>') && svg.includes(pi.COLORS[c][0]), s + '/' + c);
  assert.ok(!/undefined|NaN/.test(svg), s);
  assert.notStrictEqual(i.dark, i.light, 'each theme has its own shade');
}
assert.strictEqual(pi.area('Payroll: Pay Week Types'), 'Payroll');
assert.strictEqual(pi.area('Project Management: Job Custom Info'), 'Project Management');
assert.strictEqual(pi.area('Fix the crash at 10:30'), '');
assert.strictEqual(pi.hue('Payroll'), pi.hue('payroll'));
for (let i = 0; i < 200; i++) assert.ok(pi.HUES.includes(pi.hue('repo-' + i)));
assert.ok([...pi.areaColors(['Payroll: a', 'Inventory: b']).values()].every((c) => pi.HUES.includes(c)));

const m = pi.areaColors(['Payroll: a', 'Inventory: b', 'Payroll: c', 'no area', 'Project Management: d', 'Accounting: e']);
assert.deepStrictEqual([...m.keys()], ['Payroll', 'Inventory', 'Project Management', 'Accounting']);
assert.strictEqual(new Set(m.values()).size, 4, 'areas on screen together look different');
assert.strictEqual(pi.areaColors(Array.from({ length: 12 }, (_, i) => 'Area' + i + ': x')).size, 12);

assert.strictEqual(pi.label('breaking'), '🟠 breaking');
assert.strictEqual(pi.label('Bug'), '🔴 Bug');
assert.strictEqual(pi.label('payroll'), 'payroll');
assert.deepStrictEqual([undefined, 5, 75, 95].map(pi.usageDot), ['', '🟢', '🟡', '🔴']);
console.log('pickicons checks ok');
