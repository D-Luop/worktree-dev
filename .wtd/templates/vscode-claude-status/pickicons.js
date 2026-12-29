// Coloured icons for the New Session steps. A Quick Pick can't colour its text, but an item's icon can be
// any image, so these are small SVGs: the shape says what it is, the colour which repo, area or state.
// Pure helpers, checked with plain node (check-pickicons.js).

// [dark theme, light theme]
const COLORS = {
  red: ['#f47067', '#c62828'], orange: ['#f0883e', '#b45309'], yellow: ['#e3b341', '#8a6100'], green: ['#57ab5a', '#1a7f37'],
  teal: ['#39c5cf', '#0b7285'], blue: ['#539bf5', '#0969da'], purple: ['#b083f0', '#7c3aed'], pink: ['#e275ad', '#bf3989'],
  claude: ['#d97757', '#c15f3c'], gray: ['#8b949e', '#6e7781'],
};
const HUES = ['blue', 'orange', 'green', 'purple', 'pink', 'teal', 'yellow', 'red'];

const line = (d) => (c) => '<g fill="none" stroke="' + c + '" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">' + d + '</g>';
const SHAPES = {
  issue: (c) => '<circle cx="8" cy="8" r="6" fill="none" stroke="' + c + '" stroke-width="1.5"/><circle cx="8" cy="8" r="1.8" fill="' + c + '"/>',
  // assigned to you: filled in
  mine: (c) => '<circle cx="8" cy="8" r="6.75" fill="' + c + '"/><circle cx="8" cy="6.2" r="1.9" fill="#fff"/><path d="M4.4 11.6a3.7 3.7 0 0 1 7.2 0z" fill="#fff"/>',
  note: line('<path d="M3 2.5h10v7.5l-3.5 3.5H3z"/><path d="M13 10H9.500v3.500"/>'),
  plus: (c) => '<circle cx="8" cy="8" r="6.75" fill="' + c + '"/><path d="M8 4.800v6.400M4.800 8h6.400" stroke="#fff" stroke-width="1.600" stroke-linecap="round"/>',
  branch: line('<circle cx="4.500" cy="3.500" r="1.700"/><circle cx="4.500" cy="12.500" r="1.700"/><circle cx="11.500" cy="5" r="1.700"/><path d="M4.500 5.200v5.600M11.500 6.700c0 2.600-7 1.600-7 4.100"/>'),
  people: line('<circle cx="8" cy="4.500" r="2.200"/><path d="M4 13.500a4 4 0 0 1 8 0z"/><path d="M3.700 6.300a1.500 1.500 0 1 1 .3-2.900M1.300 11.500a3 3 0 0 1 2-2.600M12.300 6.300a1.500 1.500 0 1 0-.3-2.900M14.700 11.500a3 3 0 0 0-2-2.600"/>'),
  repo: (c) => '<path d="M3 3a1.500 1.500 0 0 1 1.500-1.500H13v13H4.500A1.500 1.500 0 0 1 3 13z" fill="' + c + '" fill-opacity=".22"/>' + line('<path d="M3 13V3a1.500 1.500 0 0 1 1.500-1.500H13v13H4.500a1.500 1.500 0 0 1 0-3H13M6 4.500h4"/>')(c),
  folder: line('<path d="M1.500 12.500v-9h4.500l1.500 2h7v7z"/>'),
  bulb: line('<path d="M5.800 10.500a4.300 4.300 0 1 1 4.400 0v1.500H5.800zM6.500 14.300h3"/>'),
  sparkle: (c) => '<path d="M8 1l1.700 5.300L15 8l-5.300 1.700L8 15l-1.700-5.300L1 8l5.300-1.700z" fill="' + c + '"/>',
  hex: line('<path d="M8 1.500l5.600 3.250v6.500L8 14.500l-5.600-3.250v-6.500z"/><path d="M6 6.500L8 8 6 9.500M8.800 9.800h1.700"/>'),
  windows: (c) => '<path d="M1.500 3.300l5.500-.8v5H1.500zM8 2.350l6.500-.95v6.100H8zM1.500 8.500H7v5l-5.500-.8zM8 8.500h6.500v6.100L8 13.650z" fill="' + c + '"/>',
  terminal: (c) => '<rect x="1.500" y="2.500" width="13" height="11" rx="1.500" fill="' + c + '" fill-opacity=".18"/>' + line('<rect x="1.500" y="2.500" width="13" height="11" rx="1.500"/><path d="M4.500 6l2 2-2 2M8.500 10.200h3"/>')(c),
  remote: line('<path d="M1.500 5h11M10 2.300L12.700 5 10 7.700M14.500 11h-11M6 8.300L3.300 11 6 13.700"/>'),
  link: line('<path d="M6.500 9.500l3-3M7 4.500l1.500-1.500a3 3 0 0 1 4.500 4.500L11.500 9M9 11.500L7.500 13A3 3 0 0 1 3 8.500L4.500 7"/>'),
};

const uri = (shape, c) => 'data:image/svg+xml;base64,' + Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16">' + SHAPES[shape](c) + '</svg>').toString('base64');

// → { dark, light } data URIs
function icon(shape, color) { const c = COLORS[color] || COLORS.gray; return { dark: uri(shape, c[0]), light: uri(shape, c[1]) }; }

// a colour of its own for each name, the same every time
function hue(name) {
  let h = 2166136261;
  for (const ch of String(name || '').toLowerCase()) h = Math.imul(h ^ ch.codePointAt(0), 16777619) >>> 0;
  return HUES[((h ^ (h >>> 15)) >>> 0) % HUES.length];
}

// 'Payroll: Pay Week Types' → 'Payroll'
function area(title) { const m = /^\s*([A-Za-z][\w &/-]{1,30}):\s/.exec(String(title || '')); return m ? m[1].trim() : ''; }

// areas in the order they come up, each a colour the ones before it don't have (while there are enough)
function areaColors(titles) {
  const out = new Map();
  for (const t of titles) {
    const a = area(t);
    if (!a || out.has(a)) continue;
    const used = new Set(out.values()), at = HUES.indexOf(hue(a));
    out.set(a, HUES.map((_, i) => HUES[(at + i) % HUES.length]).find((h) => !used.has(h)) || HUES[at]);
  }
  return out;
}

const DOTS = [[/break|urgent|critical|blocker|p0/i, '🟠'], [/bug|regression|crash|defect/i, '🔴'], [/doc/i, '🔵'], [/feat|enhance/i, '🟢'], [/test|chore|refactor|tech/i, '🟣']];
function label(l) { const d = DOTS.find(([re]) => re.test(l)); return (d ? d[1] + ' ' : '') + l; }

// how much of a usage limit is gone
function usageDot(used) { return typeof used !== 'number' ? '' : used >= 90 ? '🔴' : used >= 70 ? '🟡' : '🟢'; }

module.exports = { SHAPES, COLORS, HUES, icon, hue, area, areaColors, label, usageDot };
