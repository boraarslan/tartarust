'use strict';
const $ = (s, r = document) => r.querySelector(s), esc = s => String(s).replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`), clamp = (v, a, b) => Math.min(b, Math.max(a, v)), clone = o => JSON.parse(JSON.stringify(o));

// ---- the key picker's catalogue, in the driver's own groups
const span = (n, f) => Array.from({ length: n }, (_, i) => f(i));
const GROUPS = {
  Letters: [...'ABCDEFGHIJKLMNOPQRSTUVWXYZ'], Numbers: [...'1234567890'], Function: span(24, i => 'F' + (i + 1)), Modifiers: ['Ctrl', 'Shift', 'Alt', 'Super', 'Right Ctrl', 'Right Shift', 'Right Alt'],
  Navigation: ['↑', '↓', '←', '→', 'Home', 'End', 'Page Up', 'Page Down'], Editing: ['Space', 'Enter', 'Tab', 'Esc', 'Backspace', 'Insert', 'Delete', 'Caps Lock'], Symbols: [...'`-=[]\\;\',./'],
  Numpad: [...span(10, i => 'Num ' + i), 'Num .', 'Num /', 'Num *', 'Num −', 'Num +', 'Num Enter'], Media: ['Vol +', 'Vol −', 'Mute', 'Play', 'Next', 'Previous'], System: ['Print Screen', 'Scroll Lock', 'Pause', 'Menu'], Mouse: ['Left Click', 'Right Click', 'Middle Click', 'Back', 'Forward']
};
const CODES = { ShiftLeft: 'Shift', ControlLeft: 'Ctrl', AltLeft: 'Alt', Escape: 'Esc', CapsLock: 'Caps Lock' };

// ---- actions a key can have
const K = (...k) => ({ t: 'key', k }), M = n => ({ t: 'macro', n }), HY = { t: 'hyper' }, OFF = { t: 'off' };
const label = a => !a ? '' : { key: () => a.k.join('+'), mouse: () => a.n, macro: () => a.n, profile: () => a.n, run: () => a.n.split(' ')[0], hyper: () => 'Hypershift', off: () => 'Off' }[a.t]();
const KINDS = [['key', 'Keyboard'], ['mouse', 'Mouse'], ['macro', 'Macro'], ['run', 'Launch'], ['profile', 'Switch Profile'], ['hyper', 'Hypershift'], ['off', 'Disable']];

// ---- inputs
const GRID = 'Esc|1,2,3,4,5,Tab,Q,W,E,R,Caps,A,S,D,F,Shift,Z,X,C'.split('|')[1].split(','), ANALOG = [...GRID, 'Space'];
const PAD = { nw: ['↖', 4.76, 4.76], n: ['↑', 36.31, 0], ne: ['↗', 67.86, 4.76], w: ['←', 0, 36.31], e: ['→', 72.62, 36.31], sw: ['↙', 4.76, 67.86], s: ['↓', 36.31, 72.62], se: ['↘', 67.86, 67.86] };
const NAGA = { dpiu: 'DPI ▲', dpid: 'DPI ▼', tl: 'Tilt ◀', tr: 'Tilt ▶', hyp: 'Ring finger', mode: 'Scroll mode', ai: 'AI', prof: 'Profile' };
const nameOf = id => NAGA[id] || (S.dev === 'tartarus' && (NUMBER[id] || { Alt: 'Thumb button' }[id])) || PAD[id]?.[0] || (S.dev === 'naga' ? 'Side ' + id.slice(1) : id);

// ---- sample data
const light = (fx, br, c = ['#44D62C', '#00D4FF']) => ({ fx, br, c, sp: 2, dir: 1, n: 1, frame: {} });
const soft = Object.fromEntries(ANALOG.map(k => [k, { a: 1.2, r: 1 }])), quick = { a: .8, r: .6 };
let DB = {
  auto: true, macros: [{ n: 'Burst', s: [['d', '1'], ['u', '1'], ['w', 40], ['d', '2'], ['u', '2'], ['w', 40], ['d', '3'], ['u', '3']] }, { n: 'Loot', s: [['d', 'Shift'], ['d', 'F'], ['w', 120], ['u', 'F'], ['u', 'Shift']] }, { n: 'Paste line', s: [['d', 'Ctrl'], ['d', 'V'], ['u', 'V'], ['u', 'Ctrl'], ['d', 'Enter'], ['u', 'Enter']] }],
  tartarus: {
    name: 'Tartarus Pro', def: 0, profiles: [
      { name: 'Default', app: '', thumb: 4, light: light('Spectrum', 100), base: { Shift: HY }, hyper: {}, act: {} },
      { name: 'Shooter', app: 'shooter.exe', thumb: 4, light: light('Spectrum', 100), act: { ...soft, W: quick, A: quick, S: quick, D: quick, 1: { a: 1.2, r: 1, s: 3.2, sa: '2' } }, base: { 1: K('Esc'), 2: K('1'), 3: K('2'), 4: K('3'), 5: K('4'), R: K('B'), Caps: OFF, F: M('Loot'), Shift: HY, Alt: K('V') }, hyper: { Q: K('Ctrl', 'Z'), R: M('Paste line'), A: K('F1'), S: K('F2'), D: K('F3'), F: K('F4'), C: { t: 'profile', n: 'MMO' }, n: K('Vol +'), s: K('Vol −') } },
      { name: 'MMO', app: 'mmo.exe', thumb: 8, light: light('Static', 60, ['#00D4FF', '#FF8800']), base: { 1: M('Burst'), Shift: HY, Tab: K('F6') }, hyper: Object.fromEntries('1 2 3 4 5 Q E'.split(' ').map(k => [k, K('Alt', k)])), act: {} },
      { name: 'Blender', app: 'blender', thumb: 8, light: light('Custom', 80), base: { 1: K('Num 1'), 2: K('Num 3'), 3: K('Num 7'), Shift: HY }, hyper: { Q: K('Ctrl', 'Z') }, act: {} }]
  },
  naga: {
    name: 'Naga V3 Pro', batt: 100, def: 0, fitted: '12', dpi: [800], stage: 0, poll: 1000, wheel: 'Tactile', reel: false, accel: false, sleep: 5, low: 5, profiles: [
      { name: 'Default', app: '', light: light('Static', 70), base: { hyp: HY, tl: K('Alt', '←'), tr: K('Alt', '→'), ai: K('Super', 'Space'), a1: K('Ctrl', 'C'), a2: K('Ctrl', 'V'), a3: K('Ctrl', 'Z'), a10: M('Paste line'), b1: K('Ctrl', 'C'), b2: K('Ctrl', 'V') }, hyper: { dpiu: K('Vol +'), dpid: K('Vol −'), mode: K('Mute'), a1: K('Ctrl', 'Shift', 'C'), a2: K('Ctrl', 'Shift', 'V'), b1: K('Ctrl', 'Shift', 'C') } },
      { name: 'MMO', app: 'mmo.exe', light: light('Wave', 80), base: { hyp: HY, tl: K('Tab'), tr: K('Shift', 'Tab'), dpiu: K('F7'), dpid: K('F8'), a12: M('Burst') }, hyper: Object.fromEntries(span(12, i => ['a' + (i + 1), K('Ctrl', '1234567890-='[i])])) }]
  },
  dock: { name: 'Mouse Dock Pro', slots: ['Naga V3 Pro', null], light: light('Spectrum', 100) }
};
[...'123QWERASDF'].forEach((k, i) => DB.tartarus.profiles[3].light.frame[k] = i < 3 ? '#F5B942' : i < 7 ? '#44D62C' : '#0080FF');

const PAGES = { tartarus: ['customize', 'lighting', 'calibration', 'macros', 'profiles'], naga: ['customize', 'lighting', 'performance', 'macros', 'profiles'], dock: ['lighting', 'pairing'] };
const S = { dev: 'tartarus', page: { tartarus: 'customize', naga: 'customize', dock: 'lighting' }, act: { tartarus: 1, naga: 0 }, sel: { tartarus: 'R', naga: 'a1' }, layer: 'base', cal: ['W'], mac: 0, plate: '12', flip: false, scale: 1, q: '', hi: 0 };
const dev = () => DB[S.dev], prof = () => dev().profiles?.[S.act[S.dev]], sel = () => S.sel[S.dev], bindOf = (l = S.layer, id = sel()) => prof()?.[l][id], lightOf = () => S.dev === 'dock' ? DB.dock.light : prof().light, actOf = id => ({ a: 1.5, r: 1.3, ...(prof().act?.[id] || {}) });

let saved = JSON.stringify(DB); const dirty = () => JSON.stringify(DB) !== saved;
const edit = fn => { fn(); render(); }, shut = () => { S.open = ''; S.q = ''; S.hi = 0; };
let toastTimer; const toast = m => { S.toast = m; clearTimeout(toastTimer); toastTimer = setTimeout(() => { S.toast = ''; render(); }, 2400); render(); };
const setBind = a => edit(() => { a ? prof()[S.layer][sel()] = a : delete prof()[S.layer][sel()]; S.kind = ''; });
const focus = q => S.focus = q; // done by the next render
function setAct(h, v) {
  if (isNaN(v)) return render();
  edit(() => { for (const id of S.cal) { const c = actOf(id), n = x => Math.round(x * 100) / 100; if (h === 'a') { c.a = clamp(v, .1, (c.s || 4.05) - .05); if (c.r >= c.a) c.r = c.a - .05; } else if (h === 'r') c.r = clamp(v, .05, c.a - .05); else c.s = clamp(v, c.a + .05, 4); for (const k of 'ars') if (c[k]) c[k] = n(c[k]); prof().act[id] = c; } });
}
function eachBind(fn) { for (const d of ['tartarus', 'naga']) for (const p of DB[d].profiles) for (const l of ['base', 'hyper']) for (const k of Object.keys(p[l])) fn(p[l], k); }

// ---- what the picker does with a key
const PICK = {
  chord: n => setBind(GROUPS.Mouse.includes(n) ? { t: 'mouse', n } : K(...(bindOf()?.t === 'key' ? bindOf().k : []), n)), mouse: n => setBind({ t: 'mouse', n }), second: n => edit(() => S.cal.forEach(id => prof().act[id] = { ...actOf(id), sa: n })),
  t: n => edit(() => DB.macros[S.mac].s.push(['d', n], ['u', n])), d: n => edit(() => DB.macros[S.mac].s.push(['d', n])), u: n => edit(() => DB.macros[S.mac].s.push(['u', n])), step: n => edit(() => { DB.macros[S.mac].s[S.step][1] = n; S.step = -1; })
};
const found = () => Object.entries(GROUPS).filter(([g]) => S.open !== 'mouse' || g === 'Mouse').map(([g, ks]) => [g, ks.filter(k => (k + ' ' + g).toLowerCase().includes(S.q.toLowerCase()))]).filter(([, ks]) => ks.length);

const A = {
  dev: d => { S.dev = d; S.layer = 'base'; shut(); go(); }, page: p => { S.page[S.dev] = p; shut(); go(); }, open: o => { const was = S.open === o; shut(); if (!was) { S.open = o; if (PICK[o]) focus('.pick .f'); } render(); }, shut: () => { shut(); S.dlg = ''; render(); },
  prof: i => { S.act[S.dev] = +i; shut(); render(); }, save: () => { saved = JSON.stringify(DB); render(); }, discard: () => { DB = JSON.parse(saved); for (const d of ['tartarus', 'naga']) S.act[d] = Math.min(S.act[d], DB[d].profiles.length - 1); S.mac = 0; render(); },
  scale: d => { S.scale = clamp(S.scale + d * .1, .7, 1.8); document.documentElement.style.setProperty('--s', S.scale); render(); }, daemon: () => { shut(); toast('The daemon restarts here'); }, win: () => toast('Window buttons work in the app'),
  thumb: () => edit(() => { prof().thumb = 12 - prof().thumb; if (prof().thumb === 4 && ['nw', 'ne', 'sw', 'se'].includes(sel())) S.sel.tartarus = ''; }),
  kind: k => { if (k === 'hyper') return setBind(HY); if (k === 'off') return setBind(OFF); if (['hyper', 'off'].includes(bindOf()?.t)) delete prof()[S.layer][sel()]; S.kind = k; shut(); render(); }, unkey: i => setBind(bindOf().k.length > 1 ? K(...bindOf().k.filter((_, j) => j != i)) : null), pick: n => { const o = S.open; shut(); PICK[o](n); },
  name: (t, i) => { shut(); setBind(t === 'macro' ? M(DB.macros[i].n) : { t, n: dev().profiles[i].name }); }, reset: () => setBind(null), layer: l => { S.layer = l; S.kind = ''; render(); }, bind: (l, id) => choose(id, l), plate: p => { S.plate = p; S.sel.naga = { 12: 'a1', 6: 'b1', 2: '' }[p]; render(); }, flip: f => { S.flip = f === '1'; render(); },
  fx: f => edit(() => lightOf().fx = f), col: (i, c) => setCol(i, c), n: n => edit(() => lightOf().n = +n), dir: d => edit(() => lightOf().dir = +d), sp: v => edit(() => lightOf().sp = +v),
  all: () => { S.cal = [...ANALOG]; render(); }, clear: () => { S.cal = []; render(); }, unact: () => edit(() => S.cal.forEach(id => delete prof().act[id])), unactAll: () => edit(() => prof().act = {}), dual: () => edit(() => { const on = !actOf(S.cal[0]).s; for (const id of S.cal) { const c = actOf(id); if (on) { c.s = Math.max(3, c.a + .5); c.sa = 'Shift'; } else { delete c.s; delete c.sa; } prof().act[id] = c; } }),
  mac: i => { S.mac = +i; S.step = -1; shut(); render(); }, macNew: () => edit(() => { let n = 1; while (DB.macros.some(m => m.n === 'Macro ' + n)) n++; S.mac = DB.macros.push({ n: 'Macro ' + n, s: [] }) - 1; focus('#mname'); }), macDel: i => edit(() => { const [m] = DB.macros.splice(i, 1); eachBind((o, k) => o[k].t === 'macro' && o[k].n === m.n && delete o[k]); S.mac = clamp(S.mac, 0, DB.macros.length - 1); }),
  delay: () => edit(() => { S.step = DB.macros[S.mac].s.push(['w', 50]) - 1; focus('.step.ed input'); }), step: i => { if (S.step == i) return; S.step = +i; shut(); if (DB.macros[S.mac].s[i][0] === 'w') focus('.step.ed input'); else return A.open('step'); render(); }, stepDel: i => edit(() => { DB.macros[S.mac].s.splice(i, 1); S.step = -1; }), macClear: () => edit(() => DB.macros[S.mac].s = []),
  pNew: () => edit(() => { let n = 1; while (dev().profiles.some(p => p.name === 'Profile ' + n)) n++; dev().profiles.push({ name: 'Profile ' + n, app: '', thumb: 8, light: light('Static', 60), base: {}, hyper: {}, act: {} }); focus(`#pn${dev().profiles.length - 1}`); }), pDup: i => edit(() => { const c = clone(dev().profiles[i]); c.name += ' copy'; dev().profiles.push(c); shut(); }),
  pDef: i => edit(() => { dev().def = +i; shut(); }), pDel: i => edit(() => { dev().profiles.splice(i, 1); if (dev().def > i) dev().def--; if (S.act[S.dev] > i) S.act[S.dev]--; shut(); }), rename: i => { shut(); focus('#pn' + i); render(); }, link: i => { S.link = +i; focus('#link'); render(); }, unlink: i => edit(() => dev().profiles[i].app = ''), auto: () => edit(() => DB.auto = !DB.auto), dlg: d => { shut(); S.dlg = d; S.over = false; focus('.over .f'); render(); }, over: () => { S.over = !S.over; render(); }, dlgGo: () => { const d = S.dlg; S.dlg = ''; toast(d === 'Import' ? 'Files are imported in the app' : 'Files are exported in the app'); },
  set: (k, v) => edit(() => dev()[k] = v === 'flip' ? !dev()[k] : isNaN(v) ? v : +v), dpiAdd: () => edit(() => dev().dpi.push(clamp(dev().dpi.at(-1) * 2, 100, 50000))), dpiDel: i => edit(() => { dev().dpi.splice(i, 1); dev().stage = Math.min(dev().stage, dev().dpi.length - 1); }), unpair: i => edit(() => DB.dock.slots[i] = null),
  pair: () => { S.scan = !S.scan; render(); if (S.scan) setTimeout(() => { if (!S.scan) return; S.scan = false; const i = DB.dock.slots.indexOf(null); if (DB.dock.slots.includes('Naga V3 Pro')) toast('No new mouse found'); else edit(() => DB.dock.slots[i] = 'Naga V3 Pro'); }, 3500); }
};
const setCol = (i, c) => edit(() => { const l = lightOf(); l.fx === 'Custom' ? l.frame[sel()] = c : l.c[i] = c; });
const I = {
  q: v => { S.q = v; S.hi = 0; render(); }, br: v => edit(() => lightOf().br = +v), col: (v, i) => setCol(i, v.toUpperCase()), act: (v, h) => setAct(h, parseFloat(String(v).replace(',', '.'))), run: v => edit(() => v.trim() ? prof()[S.layer][sel()] = { t: 'run', n: v } : delete prof()[S.layer][sel()]),
  mname: v => edit(() => { const o = DB.macros[S.mac].n; if (!v.trim() || DB.macros.some(m => m.n === v)) return; DB.macros[S.mac].n = v; eachBind((b, k) => { if (b[k].t === 'macro' && b[k].n === o) b[k] = M(v); }); }), wait: v => edit(() => { DB.macros[S.mac].s[S.step][1] = clamp(parseInt(v) || 0, 0, 86400000); S.step = -1; }), pname: (v, i) => edit(() => { if (v.trim()) dev().profiles[i].name = v.trim(); }), link: v => edit(() => { if (S.link >= 0) dev().profiles[S.link].app = v.trim(); S.link = -1; }), dpi: (v, i) => edit(() => dev().dpi[i] = clamp(Math.round(+v / 50) * 50 || 800, 100, 50000)), num: (v, k) => edit(() => dev()[k] = +v)
};
function choose(id, layer = S.layer) { const same = sel() === id && S.layer === layer; S.sel[S.dev] = same ? '' : id; S.layer = layer; S.kind = ''; shut(); if (/^[ab]\d/.test(id) && S.dev === 'naga') S.plate = id[0] === 'a' ? '12' : '6'; render(); }

// ---- small parts
const btn = (a, h, c = 'b', t = '') => `<button class="${c}" data-a="${a}"${t ? ` title="${esc(t)}" aria-label="${esc(t)}"` : ''}>${h}</button>`;
const seg = (list, on, a, t) => `<div class="seg" role="group" aria-label="${t}">${list.map(([v, l]) => `<button class="${v == on ? 'on' : ''}" aria-pressed="${v == on}" data-a="${a}|${v}">${l}</button>`).join('')}</div>`;
const sw = (on, a, t) => `<button class="sw ${on ? 'on' : ''}" role="switch" aria-checked="${!!on}" aria-label="${t}" data-a="${a}"></button>`;
const range = (id, v, min, max, i, t, step = 1, c = '') => `<input type="range" class="${c}" id="${id}" aria-label="${t}" min="${min}" max="${max}" step="${step}" value="${v}" style="--v:${(v - min) / (max - min) * 100}%" data-i="${i}">`;
const away = () => S.open ? '<div class="away" data-a="shut"></div>' : '';
function picker() {
  let n = -1;
  return `<div class="pop pick"><input class="f" id="q" placeholder="Search" aria-label="Search keys" autocomplete="off" spellcheck="false" value="${esc(S.q)}" data-i="q"><div>${found().map(([g, ks]) => `<h4>${g}</h4>${ks.map(k => { n++; return `<button class="${n === S.hi && S.q ? 'on' : ''}" data-a="pick|${esc(k)}">${esc(k)}</button>`; }).join('')}`).join('') || '<h4>No match</h4>'}</div></div>`;
}
const drop = (o, text, ph) => `<button class="drop ${text ? '' : 'ph'}" data-a="open|${o}">${esc(text || ph)}</button>`;
const nothing = t => `<div class="none"><svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="6.500"/><path d="M12 2v7M12 15v7M2 12h7M15 12h7"/></svg>${t}</div>`;

// ---- header
const GLYPH = {
  tartarus: '<rect x="2" y="4" width="13" height="16" rx="1.500"/><path d="M5 8h1M8.500 8h1M12 8h1M5 12h1M8.500 12h1M12 12h1M5 16h1M8.500 16h1M12 16h1"/><circle cx="19.500" cy="11" r="2.800"/><path d="M17 17.500h5"/>',
  naga: '<path d="M10.800 2.500v7.500h2.400V2.500l5 1.800c1 3-.2 4 1.300 6 .8 6-2.500 11.200-7.500 11.200S4.500 17 5.500 11C6 8 5 6 6 4.300z"/>', dock: '<path d="M12 1.500v4"/><rect x="5.500" y="5.500" width="13" height="17" rx="6.500"/><rect x="7.800" y="9.500" width="8.400" height="11" rx="4.200"/>'
};
function header() {
  const p = S.page[S.dev], menu = S.open === 'app' ? `<div class="pop" style="right:1rem;top:4.6rem;padding:1rem;gap:1rem"><div class="row"><span class="l sp">UI</span>${btn('scale|-1', '−', 'b', 'Smaller')}<output>${Math.round(S.scale * 150)}%</output>${btn('scale|1', '+', 'b', 'Larger')}</div><div class="row"><i class="led"></i><output class="sp">0.3.0</output>${btn('daemon', 'Restart daemon')}</div></div>` : '';
  return `<header><div class="mark"><i></i></div>${Object.keys(GLYPH).map(d => `<button class="tab ${d === S.dev ? 'on' : ''}" data-a="dev|${d}" aria-current="${d === S.dev}"><svg viewBox="0 0 24 24" aria-hidden="true">${GLYPH[d]}</svg>${DB[d].name}<i class="led" title="Connected"></i>${DB[d].batt ? `<small>${DB[d].batt}%</small>` : ''}</button>`).join('')}<span class="sp"></span><div class="win">${btn('open|app', '☰', '', 'App')}<span aria-hidden="true">–</span><span aria-hidden="true">□</span><span aria-hidden="true">✕</span></div>${menu}</header>
  <nav class="rail">${PAGES[S.dev].map(q => `<button class="${q === p ? 'on' : ''}" aria-current="${q === p}" data-a="page|${q}">${q}</button>`).join('')}<span class="sp"></span><div class="who">${dirty() ? `<i class="led a" title="Unsaved"></i>${btn('discard', 'Discard')}${btn('save', 'Save', 'b go')}` : ''}${prof() ? drop('prof', prof().name) : ''}${S.open === 'prof' ? `<div class="pop" style="right:0;top:3.4rem;min-width:20rem">${dev().profiles.map((q, i) => btn('prof|' + i, esc(q.name), i === S.act[S.dev] ? 'on' : '')).join('')}</div>` : ''}</div></nav>`;
}

// ---- layer switch in the corner of the bench, and what a part shows on the open layer
const bench = (inner, cls = '') => `<div class="bench ${S.layer === 'hyper' ? 'h' : ''}"><div class="layers" role="group" aria-label="Layer">${[['base', 'BASE', 'r'], ['hyper', 'HYPERSHIFT', 'a']].map(([l, n, c]) => `<button class="${S.layer === l ? 'on' : ''}" aria-pressed="${S.layer === l}" data-a="layer|${l}"><i class="led ${c}"></i>${n}</button>`).join('')}</div><div class="stage two ${cls}">${inner}</div></div>`;
const plain = id => PAD[id]?.[0] || (NUMBER[id] || id === 'Alt' ? id : '');
// While Hypershift is held, a key without its own Hypershift action still does its Base action.
function shows(id) {
  const own = bindOf(S.layer, id), a = own || (S.layer === 'hyper' ? bindOf('base', id) : null), hyper = S.layer === 'hyper';
  return { text: a ? label(a) : plain(id), set: !!a, off: a?.t === 'off', on: sel() === id, attr: `data-cap="${id}"`, title: a ? label(a) : '', cls: own ? hyper ? 'hy' : 'set' : 'def' };
}
const customizeTartarus = () => bench(`<div class="draw top">${tartarusTop({ face: shows })}</div><div class="draw thumb">${tartarusThumb({ face: shows, ways: prof().thumb })}</div>`) + inspector();

// ---- side panel: what the selected key does
function inspector() {
  const id = sel(); if (!id) return nothing('Select a key'); if (id === 'wheel') return `<aside class="panel"><div class="head"><kbd>▲ ▼</kbd></div><span style="color:var(--dim)">The wheel can't be remapped yet.</span></aside>`;
  const a = bindOf(), k = S.kind || a?.t || 'key', o = S.layer === 'base' ? 'hyper' : 'base', same = a?.t === k ? a : null;
  const names = (list, t) => list.length ? `<div class="fld">${drop('names', same?.n, t === 'macro' ? 'Choose a macro' : 'Choose a profile')}${S.open === 'names' ? `<div class="pop" style="left:0;right:0;top:3.6rem">${list.map((n, i) => btn(`name|${t}|${i}`, esc(n), n === same?.n ? 'on' : '')).join('')}</div>` : ''}</div>` : '<span class="unit">No macros yet</span>';
  const value = {
    key: () => `<div class="fld"><div class="pills">${(same?.k || []).map((n, i) => `<span class="pill">${esc(n)}${btn('unkey|' + i, '×', 'x', 'Remove ' + n)}</span>`).join('')}<button class="add ${S.open === 'chord' ? 'on' : ''}" data-a="open|chord">${same ? '+ add key' : '+ pick a key'}</button></div>${S.open === 'chord' ? picker() : ''}</div>`,
    mouse: () => `<div class="fld">${drop('mouse', same?.n, 'Choose a button')}${S.open === 'mouse' ? picker() : ''}</div>`, macro: () => names(DB.macros.map(m => m.n), 'macro'), profile: () => names(dev().profiles.map(p => p.name), 'profile'), run: () => `<input class="f" id="run" aria-label="Command" placeholder="firefox --new-window" value="${esc(same?.n || '')}" data-c="run">`
  }[k];
  return `<aside class="panel ${S.open ? 'open' : ''}"><div class="head ${S.layer === 'hyper' ? 'h' : ''}"><kbd>${esc(nameOf(id))}</kbd><b class="${a ? '' : 'def'}">${esc(label(a) || label(S.layer === 'hyper' ? bindOf('base') : null) || plain(id) || 'Default')}</b></div><div class="chips">${KINDS.map(([v, l]) => btn('kind|' + v, l, v === k ? 'on' : '')).join('')}</div>${value ? value() : ''}<hr><div class="row">${btn(`layer|${o}`, `<i class="led ${o === 'hyper' ? 'a' : 'r'}"></i>${esc(label(bindOf(o)) || (o === 'hyper' ? 'Same as Base' : plain(id) || 'Default'))}`, 'other', o === 'hyper' ? 'Edit on Hypershift' : 'Edit on Base')}<span class="sp"></span>${a ? btn('reset', 'Reset') : ''}</div></aside>`;
}

// ---- Naga: the mouse with its bindings around it, side plate next to it
const cell = (id, st = '') => { const f = shows(id); return `<div class="cell ${sel() === id ? 'on' : ''}" style="${st}"><span class="k">${/^[ab]\d/.test(id) ? id.slice(1) : nameOf(id)}</span><button class="v ${f.cls} ${f.on ? 'on' : ''}" data-a="bind|${S.layer}|${id}" aria-label="${esc(nameOf(id))}" title="${esc(f.title || 'Default')}">${esc(f.text)}</button></div>`; };
function figure() {
  const wire = { dpiu: [0, 30, 'L', 164, 72], dpid: [0, 96, 'L', 161, 131], tl: [0, 162, 'L', 272, 138], tr: [530, 30, 'R', 353, 138], hyp: [530, 96, 'R', 503, 176], mode: [530, 180, 'R', 327, 238], ai: [530, 256, 'R', 328, 283] }, back = { prof: [530, 273, 'R', 428, 303] }, on = S.flip ? back : wire;
  return `<div class="fig">${S.flip ? nagaBottom({ plate: S.plate }) : nagaTop({ plate: S.plate })}<svg class="wire" viewBox="0 0 660 600" aria-hidden="true">${Object.entries(on).map(([id, [x, y, s, tx, ty]]) => { const c = sel() === id ? 'on' : '', yc = y + 31, x0 = s === 'L' ? 130 : 530, bend = s === 'L' ? Math.min(tx - 10, 150) : Math.max(tx + Math.abs(yc - ty) * .7, tx + 12); return `<path class="${c}" d="M${x0} ${yc}H${s === 'L' && tx > 200 ? 214 : Math.min(bend, s === 'R' ? 526 : 999)}L${tx} ${ty}"/><circle class="${c}" cx="${tx}" cy="${ty}" r="3.200"/>`; }).join('')}</svg>${Object.entries(on).map(([id, [x, y]]) => cell(id, `left:${x / 10}rem;top:${y / 10}rem`)).join('')}</div>`;
}
function customizeNaga() {
  const order = { 12: [3, 6, 9, 12, 2, 5, 8, 11, 1, 4, 7, 10], 6: [1, 2, 3, 6, 5, 4], 2: [] }[S.plate], pre = S.plate === '12' ? 'a' : 'b', fixed = n => `<span class="v lock" title="Can't be remapped">${n}</span>`;
  return bench(`<div class="nag">${figure()}<div class="thumbs t">${[['0', nagaTop({ plate: S.plate, p: 'tt' }), 'From above'], ['1', nagaBottom({ plate: S.plate, p: 'uu' }), 'From below']].map(([f, svg, t]) => btn('flip|' + f, svg, (f === '1') === S.flip ? 'on' : '', t)).join('')}</div></div>
  <div class="side"><div style="display:grid;gap:2.4rem">${nagaSide({ plate: S.plate })}<div class="keys" style="--n:${S.plate === '12' ? 4 : S.plate === '6' ? 3 : 2}">${S.plate === '2' ? fixed('Forward') + fixed('Back') : order.map(n => cell(pre + n)).join('')}</div></div>
  <div class="thumbs s">${['12', '6', '2'].map(p => btn('plate|' + p, nagaSide({ plate: p, p: 'm' + p }) + (p === dev().fitted ? '<i class="led" title="Fitted"></i>' : ''), p === S.plate ? 'on' : '', p + '-button plate')).join('')}</div></div>`) + inspector();
}

// ---- lighting
const PRESETS = ['#44D62C', '#FFFFFF', '#00D4FF', '#0080FF', '#0040FF', '#8000FF', '#D600FF', '#FF0080', '#FF2222', '#FF8800', '#F5B942', '#00FFA0'];
const dim = (hex, b) => '#' + [1, 3, 5].map(i => Math.round(parseInt(hex.slice(i, i + 2), 16) * b).toString(16).padStart(2, '0')).join('');
function litKey(id, i) {
  const l = lightOf(), b = l.br / 100; if (!b || l.fx === 'None') return ''; if (['Spectrum', 'Wave'].includes(l.fx)) { const col = i > 18 ? 4 : i % 5; return `--c:hsl(${[2, 45, 110, 192, 284][l.dir > 0 ? col : 4 - col]} 95% ${22 + 36 * b}%);--o:${b}`; }
  const f = .3 + .7 * b; if (l.fx === 'Custom' && !l.frame[id]) return ''; const c = l.fx === 'Custom' ? dim(l.frame[id], f) : dim(l.n === 0 && ['Breathing', 'Starlight'].includes(l.fx) ? PRESETS[Math.floor(i) % 12] : l.c[l.n === 2 && ['Breathing', 'Starlight'].includes(l.fx) ? Math.floor(i) % 2 : 0], f); return `--c:${c};--o:${b}`;
}
function litMouse() {
  const l = lightOf(), b = l.br / 100; if (!b || l.fx === 'None') return ''; const wave = ['Spectrum', 'Wave'].includes(l.fx), c = i => wave ? `hsl(${[15, 130, 210][l.dir > 0 ? i : 2 - i]} 95% ${22 + 35 * b}%)` : dim(l.n === 0 ? PRESETS[i * 3] : l.c[l.n === 2 && ['Breathing', 'Starlight'].includes(l.fx) ? i % 2 : 0], .25 + .75 * b); return `--lw:${c(0)};--ll:${c(1)};--lk:${c(2)};--lo:${b}`;
}
const colour = (i, v) => `<div class="stack"><div class="sws">${PRESETS.map(c => `<button class="${c === v.toUpperCase() ? 'on' : ''}" style="background:${c}" aria-label="${c}" data-a="col|${i}|${c}"></button>`).join('')}</div><div class="row"><input type="color" id="c${i}" aria-label="Any colour" value="${v.toLowerCase()}" data-i="col|${i}"><output>${v.toUpperCase()}</output></div></div>`;
function lighting() {
  const l = lightOf(), own = S.dev === 'tartarus', two = ['Breathing', 'Starlight'].includes(l.fx), fxs = ['None', 'Static', 'Breathing', 'Spectrum', 'Wave', 'Reactive', 'Starlight', ...(own ? ['Custom'] : [])], ring = ['Spectrum', 'Wave'].includes(l.fx) ? '' : l.c[0];
  const stage = own ? `<div class="draw top">${tartarusTop({ p: 'L', lit: true, face: id => ({ on: l.fx === 'Custom' && sel() === id, attr: GRID.includes(id) && l.fx === 'Custom' ? `data-cap="${id}"` : '', style: litKey(id, { wheel: 19, Space: 20 }[id] ?? GRID.indexOf(id)) }) })}</div>` : S.dev === 'naga' ? `<div class="show still">${nagaTop({ p: 'lt', lit: litMouse() })}</div><div class="show w still">${nagaSide({ p: 'ls', lit: litMouse() })}</div>` : `<div class="show d">${dockTop({ ring, on: l.fx === 'None' ? 0 : l.br / 100 })}</div>`;
  const parts = [`<div class="chips">${fxs.map(f => btn('fx|' + f, f, f === l.fx ? 'on' : '')).join('')}</div>`];
  if (two) parts.push(seg([[0, 'Random'], [1, '1 colour'], [2, '2 colours']], l.n, 'n', 'Colours')); if (two) for (let i = 0; i < l.n; i++) parts.push(colour(i, l.c[i])); if (['Static', 'Reactive'].includes(l.fx)) parts.push(colour(0, l.c[0]));
  if (l.fx === 'Custom') parts.push(GRID.includes(sel()) ? `<div class="head"><kbd>${nameOf(sel())}</kbd></div>` + colour(0, l.frame[sel()] || '#44D62C') : '<span class="unit">Select a key to colour it</span>');
  if (l.fx === 'Wave') parts.push(seg([[-1, 'Left'], [1, 'Right']], l.dir, 'dir', 'Direction')); if (l.fx === 'Reactive') parts.push(seg([[1, 'Short'], [2, 'Medium'], [3, 'Long']], l.sp, 'sp', 'Duration')); if (l.fx === 'Starlight') parts.push(seg([[1, 'Fast'], [2, 'Medium'], [3, 'Slow']], l.sp, 'sp', 'Speed'));
  parts.push(`<div class="fld"><label for="br">Brightness</label><div class="row">${range('br', l.br, 0, 100, 'br', 'Brightness')}<output style="min-width:4rem;text-align:right">${l.br}%</output></div></div>`);
  return `<div class="bench"><div class="stage">${stage}</div></div><aside class="panel">${parts.join('<hr>')}</aside>`;
}

// ---- calibration
const P = {}, target = {};
function calibration() {
  const board = `<div class="draw top">${tartarusTop({ p: 'C', mm: true, face: id => ANALOG.includes(id) ? { text: actOf(id).a.toFixed(1), cls: prof().act[id] ? 'hy' : 'def', on: S.cal.includes(id), attr: `data-cal="${id}"`, title: plain(id) } : {} })}</div>`; if (!S.cal.length) return `<div class="bench"><div class="stage">${board}</div></div>${nothing('Select keys, or drag across them')}`;
  const c = actOf(S.cal[0]), one = S.cal.length === 1, row = (h, l, v, min, max, cls = '') => `<div class="fld"><label for="mm${h}">${l}</label><div class="row">${range('rg' + h, v, min, max, 'act|' + h, l, .05, cls)}<input class="f mm ${cls}" id="mm${h}" inputmode="decimal" value="${v.toFixed(2)}" data-c="act|${h}"><span class="unit">mm</span></div></div>`, mark = (v, col) => `<b style="--m:${v / 4};background:var(--${col})"></b>`;
  return `<div class="bench"><div class="stage">${board}</div></div><aside class="panel ${S.open ? 'open' : ''}"><div class="head"><kbd>${one ? nameOf(S.cal[0]) : S.cal.length + ' keys'}</kbd><span class="sp"></span>${btn('all', 'Select all')}${btn('clear', 'Clear')}</div>
  <div class="row"><div class="meter sp" data-live><i></i>${mark(c.r, 'dim')}${mark(c.a, 'rust')}${c.s ? mark(c.s, 'amber') : ''}</div><output id="live" style="min-width:3.4rem;text-align:right">0.0</output><span class="unit">mm</span></div><hr>${row('a', 'Actuation', c.a, 0, 4)}${row('r', 'Release', c.r, 0, 4)}<hr><div class="row"><span class="sp">Dual-step</span>${sw(c.s, 'dual', 'Dual-step')}</div>${c.s ? row('s', 'Second actuation', c.s, 0, 4, 'am') + `<div class="fld"><span class="l">Second key</span>${drop('second', c.sa)}${S.open === 'second' ? picker() : ''}</div>` : ''}<hr><div class="row">${btn('unact', one ? 'Reset key' : 'Reset keys')}<span class="sp"></span>${btn('unactAll', 'Reset all')}</div></aside>`;
}
function paint() {
  if (S.page[S.dev] !== 'calibration' || S.dev !== 'tartarus') return;
  for (const e of document.querySelectorAll('[data-cal]')) { const p = P[e.dataset.cal] || 0; e.style.setProperty('--p', p); e.classList.toggle('dn', p * 4 >= actOf(e.dataset.cal).a); }
  const m = $('[data-live]'), v = Math.max(0, ...S.cal.map(k => P[k] || 0)); if (m) { m.style.setProperty('--p', v); $('#live').textContent = (v * 4).toFixed(1); }
}
let raf = 0; function tick() { let more = false; for (const k in target) { const t = target[k], p = P[k] || 0; P[k] = t > p ? Math.min(t, p + .07) : Math.max(t, p - .12); more ||= P[k] !== t; } paint(); raf = more ? requestAnimationFrame(tick) : 0; }
const press = (e, v) => { const n = CODES[e.code]?.replace(' Lock', '') || e.code.replace(/^(Key|Digit)/, ''); if (ANALOG.includes(n)) { target[n] = v; raf ||= requestAnimationFrame(tick); } };

// ---- macros, profiles
function macros() {
  const m = DB.macros[S.mac], add = (o, l) => `<div class="fld"><button class="b ${S.open === o ? 'on' : ''}" data-a="open|${o}">${l}</button>${S.open === o ? picker() : ''}</div>`;
  const step = ([t, v], i) => { const ed = S.step === i; return `<span class="step ${t} ${ed ? 'ed' : ''}" data-a="step|${i}"><i>${i + 1}</i>${t === 'w' ? ed ? `<input id="wait" aria-label="Delay in ms" inputmode="numeric" value="${v}" data-c="wait">ms` : v + ' ms' : (t === 'd' ? '↓ ' : '↑ ') + esc(v)}${btn('stepDel|' + i, '×', 'x', 'Remove')}${ed && S.open === 'step' ? picker() : ''}</span>`; };
  return `<aside class="panel"><div class="stack">${DB.macros.map((x, i) => `<div class="mrow ${i === S.mac ? 'on' : ''}" data-a="mac|${i}"><button class="sp" style="text-align:left">${esc(x.n)}</button><small>${x.s.length}</small>${btn('macDel|' + i, '×', 'x', 'Delete ' + x.n)}</div>`).join('')}</div>${btn('macNew', 'New macro', 'b go')}</aside>
  ${m ? `<section class="panel ${S.open ? 'open' : ''}"><input class="f title" id="mname" aria-label="Macro name" value="${esc(m.n)}" data-c="mname"><div class="row">${add('t', '+ Tap')}${add('d', '+ Key down')}${add('u', '+ Key up')}${btn('delay', '+ Delay')}<span class="sp"></span>${m.s.length ? btn('macClear', 'Clear', 'b bad') : ''}</div>${m.s.length ? `<hr><div class="pills">${m.s.map(step).join('')}</div>` : ''}</section>` : nothing('Create a macro')}`;
}
function profiles() {
  const d = dev(), row = (p, i) => {
    const on = i === S.act[S.dev], def = i === d.def, menu = S.open === 'm' + i ? `<div class="pop" style="right:.8rem;top:4rem;min-width:18rem">${on ? '' : btn('prof|' + i, 'Set active', '')}${def ? '' : btn('pDef|' + i, 'Set as default', '')}${btn('pDup|' + i, 'Duplicate', '')}${btn('dlg|Export', 'Export…', '')}${btn('rename|' + i, 'Rename', '')}<hr><button class="bad" data-a="pDel|${i}" ${on || def ? 'disabled' : ''}>${on ? 'Delete (active)' : def ? 'Delete (default)' : 'Delete'}</button></div>` : '';
    const link = S.link === i ? `<input class="f" id="link" aria-label="Linked app" placeholder="game.exe" value="${esc(p.app)}" data-c="link">` : p.app ? `<span class="link"><span class="t">${esc(p.app)}</span>${btn('unlink|' + i, '×', 'x', 'Unlink')}</span>` : btn('link|' + i, '+ Link app', 'link e');
    return `<div class="prow ${on ? 'on' : ''}"><input class="f title" id="pn${i}" aria-label="Profile name" value="${esc(p.name)}" data-c="pname|${i}">${on ? '<span class="badge l">ACTIVE</span>' : ''}${def ? '<span class="badge">DEFAULT</span>' : ''}<span class="sp"></span>${link}${btn('open|m' + i, '⋮', 'keb', 'More')}${menu}</div>`;
  };
  return `<section class="stack ${DB.auto ? '' : 'noauto'}" style="gap:.8rem"><div class="row" style="padding-bottom:.6rem">${sw(DB.auto, 'auto', 'Auto-switch by focused app')}Auto-switch by focused app<span class="sp"></span>${btn('dlg|Import', 'Import…')}${btn('pNew', 'New profile', 'b go')}</div>${d.profiles.map(row).join('')}</section>`;
}
const dialog = () => S.dlg ? `<div class="over" data-a="shut"><div class="panel" data-a="stay"><div class="head" style="font:600 1.3rem var(--mono)">${S.dlg.toUpperCase()}</div><input class="f" id="path" aria-label="File" placeholder="${S.dlg === 'Import' ? '~/profile.toml or config.toml' : '~/shooter.toml'}">${S.dlg === 'Import' ? '<input class="f" id="as" aria-label="Rename to" placeholder="Rename to (optional)">' : ''}<div class="row"><span class="sp">Overwrite existing</span>${sw(S.over, 'over', 'Overwrite existing')}</div><div class="row"><span class="sp"></span>${btn('shut', 'Cancel')}${btn('dlgGo', S.dlg, 'b go')}</div></div></div>` : '';
A.stay = () => { };

// ---- mouse settings, dock
function performance_() {
  const d = DB.naga, slide = (k, l, min, max, u) => `<div class="fld"><label for="${k}">${l}</label><div class="row">${range(k, d[k], min, max, 'num|' + k, l)}<output style="min-width:5.4rem;text-align:right">${d[k]}${u}</output></div></div>`;
  return `<div class="stage"><div class="show still">${nagaTop({ p: 'pt', plate: d.fitted })}</div></div><aside class="panel"><div class="fld"><span class="l">DPI</span><div class="pills">${d.dpi.map((v, i) => `<span class="pill" style="padding-left:.6rem;${i === d.stage && d.dpi.length > 1 ? 'border-color:var(--rust)' : ''}">${d.dpi.length > 1 ? btn('set|stage|' + i, `<i class="led ${i === d.stage ? 'r' : ''}" style="${i === d.stage ? '' : 'background:var(--line)'}"></i>`, '', 'Use ' + v) : ''}<input class="f mm" style="width:6rem;height:2rem;border:0;background:none" id="dpi${i}" aria-label="DPI stage ${i + 1}" inputmode="numeric" value="${v}" data-c="dpi|${i}">${d.dpi.length > 1 ? btn('dpiDel|' + i, '×', 'x', 'Remove') : ''}</span>`).join('')}${d.dpi.length < 5 ? btn('dpiAdd', '+ stage', 'add') : ''}</div></div><hr>
  <div class="fld"><span class="l">Polling rate, Hz</span>${seg([125, 500, 1000, 2000, 4000, 8000].map(v => [v, v]), d.poll, 'set|poll', 'Polling rate')}</div><hr><div class="fld"><span class="l">Wheel</span>${seg(['Tactile', 'Free spin', 'Precision'].map(v => [v, v]), d.wheel, 'set|wheel', 'Wheel')}</div><div class="row"><span class="sp">Smart-Reel</span>${sw(d.reel, 'set|reel|flip', 'Smart-Reel')}</div><div class="row"><span class="sp">Scroll acceleration</span>${sw(d.accel, 'set|accel|flip', 'Scroll acceleration')}</div><hr>${slide('sleep', 'Sleep after', 1, 15, ' min')}${slide('low', 'Low battery warning', 5, 50, '%')}</aside>`;
}
const pairing = () => { const l = DB.dock.light; return `<div class="stage"><div class="show d">${dockTop({ ring: ['Spectrum', 'Wave'].includes(l.fx) ? '' : l.c[0], on: l.fx === 'None' ? 0 : l.br / 100 })}</div></div><aside class="panel"><div class="stack">${DB.dock.slots.map((s, i) => s ? `<div class="slot"><i class="led"></i>${s}<span class="sp"></span><small>${DB.naga.batt}%</small>${btn('unpair|' + i, '×', 'x', 'Unpair')}</div>` : btn('pair', S.scan ? 'Searching… click to stop' : '+ Pair a mouse', 'slot e')).join('')}</div></aside>`; };

// ---- drawing without losing focus
const VIEW = { customize: () => S.dev === 'naga' ? customizeNaga() : customizeTartarus(), lighting, calibration, macros, profiles, performance: performance_, pairing };
function morph(a, b) {
  if (a.nodeType !== b.nodeType || a.nodeName !== b.nodeName) return a.replaceWith(b); if (a.nodeType === 3) { if (a.data !== b.data) a.data = b.data; return; } if (a.nodeType !== 1) return;
  for (const { name } of [...a.attributes]) if (!b.hasAttribute(name)) a.removeAttribute(name); for (const { name, value } of b.attributes) if (a.getAttribute(name) !== value) a.setAttribute(name, value);
  if (a.nodeName === 'INPUT' && a.value !== b.getAttribute('value') && (document.activeElement !== a || a.type === 'range' || !a.dataset.i)) a.value = b.getAttribute('value') ?? '';
  const x = [...a.childNodes], y = [...b.childNodes]; for (let i = 0; i < Math.max(x.length, y.length); i++) !x[i] ? a.append(y[i]) : !y[i] ? x[i].remove() : morph(x[i], y[i]);
}
let shown = '';
function render() {
  const p = S.page[S.dev], n = document.createElement('div'), key = S.dev + p; n.id = 'app'; n.innerHTML = `${header()}<main class="${p === 'macros' ? 'mac' : p === 'profiles' ? 'wide' : ''}">${VIEW[p]()}</main>${away()}${dialog()}${S.toast ? `<div class="toast" role="status">${esc(S.toast)}</div>` : ''}`;
  if (key !== shown) { $('#app').replaceWith(n); shown = key; } else morph($('#app'), n); paint();
  if (S.focus) { const e = $(S.focus); S.focus = ''; e?.focus(); e?.select?.(); }
}
const go = () => { history.replaceState(null, '', '#' + S.dev + '-' + S.page[S.dev]); render(); };
function fromHash() { const [d, p] = location.hash.slice(1).split('-'); if (PAGES[d]) { S.dev = d; if (PAGES[d].includes(p)) S.page[d] = p; } render(); }

// ---- events
addEventListener('click', e => { const b = e.target.closest('[data-a]'); if (b) { const [f, ...a] = b.dataset.a.split('|'); return A[f](...a); } const c = e.target.closest('[data-cap]'); if (c) choose(c.dataset.cap, c.dataset.layer); });
const typed = k => e => { const v = e.target.dataset?.[k]; if (v) { const [f, ...a] = v.split('|'); I[f](e.target.value, ...a); } };
addEventListener('input', typed('i')); addEventListener('change', typed('c'));
let sweep = false;
addEventListener('pointerdown', e => { const c = e.target.closest('[data-cal]')?.dataset.cal; if (!c) return; sweep = true; S.cal = e.shiftKey || e.ctrlKey ? S.cal.includes(c) ? S.cal.filter(k => k !== c) : [...S.cal, c] : S.cal.length === 1 && S.cal[0] === c ? [] : [c]; shut(); render(); });
addEventListener('pointermove', e => { if (!sweep) return; const c = document.elementFromPoint(e.clientX, e.clientY)?.closest?.('[data-cal]')?.dataset.cal; if (c && !S.cal.includes(c)) { S.cal = [...S.cal, c]; render(); } });
addEventListener('pointerup', () => sweep = false);
addEventListener('focusin', e => { if (e.target.matches('.mm')) requestAnimationFrame(() => e.target.select()); });
addEventListener('keydown', e => {
  const typing = e.target.matches?.('input:not([type=range]):not([type=color])');
  if (e.key === 'Escape') { if (S.open || S.dlg) A.shut(); else if (typing) e.target.blur(); return; }
  if (S.open && PICK[S.open]) { const list = found().flatMap(([, k]) => k); if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); S.hi = clamp(S.hi + (e.key === 'ArrowDown' ? 1 : -1), 0, list.length - 1); render(); $('.pick .on')?.scrollIntoView({ block: 'nearest' }); } else if (e.key === 'Enter' && S.q && list.length) { e.preventDefault(); A.pick(list[S.hi]); } return; }
  if (typing) { if (e.key === 'Enter') e.target.blur(); return; } if ((e.ctrlKey || e.metaKey) && e.code === 'KeyS') { e.preventDefault(); return A.save(); }
  if (S.dev === 'tartarus' && S.page.tartarus === 'calibration' && !e.ctrlKey && !e.metaKey) { if (['Tab', 'Space'].includes(e.code)) e.preventDefault(); press(e, 1); }
});
addEventListener('keyup', e => press(e, 0)); addEventListener('blur', () => { for (const k in target) target[k] = 0; tick(); }); addEventListener('hashchange', fromHash);
fromHash();
