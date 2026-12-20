const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const input = document.getElementById('q');
const list = document.getElementById('list');
const statusEl = document.getElementById('status');
const hintsEl = document.getElementById('hints');
const ghost = document.getElementById('ghost');
const foot = document.getElementById('foot');
const box = document.getElementById('box');

let items = [];      // search results
let sel = 0;
let menu = null;     // { item, acts, sel } while the actions menu is open
let armed = null;    // row waiting for a second Enter to confirm
let seq = 0;
let info = { os: 'windows' };
let error = '';
let lastMouse = [0, 0];
let menuChanged = false;

// ---------- icons ----------
const P = {
  folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
  file: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5"/>',
  pdf: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5"/><path d="M8 13h8M8 16.5h5"/>',
  image: '<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="9" cy="10" r="1.8"/><path d="m21 16-5-5-9 9"/>',
  code: '<path d="m8 8-4 4 4 4M16 8l4 4-4 4M14 5l-4 14"/>',
  zip: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M11 5h1M11 8h1M11 11h1M10.5 14h2v3h-2z"/>',
  video: '<rect x="3" y="5" width="13" height="14" rx="2"/><path d="m16 10 5-3v10l-5-3"/>',
  audio: '<path d="M9 18V5l11-2v13"/><circle cx="6.5" cy="18" r="2.5"/><circle cx="17.5" cy="16" r="2.5"/>',
  app: '<rect x="3" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="3" width="7.5" height="7.5" rx="1.5"/><rect x="3" y="13.5" width="7.5" height="7.5" rx="1.5"/><rect x="13.5" y="13.5" width="7.5" height="7.5" rx="1.5"/>',
  exe: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 8h18M6 6h.01M8.5 6h.01"/>',
  web: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18"/>',
  link: '<path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1"/><path d="M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/>',
  shell: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="m7 9 3 3-3 3M12 15h5"/>',
  power: '<path d="M12 3v9"/><path d="M6.3 6.3a8 8 0 1 0 11.4 0"/>',
  info: '<circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 8h.01"/>',
  slash: '<path d="M15 4 9 20"/>',
  shield: '<path d="M12 3 4 6v6c0 5 3.5 8 8 9 4.5-1 8-4 8-9V6z"/>',
  copy: '<rect x="8" y="8" width="12" height="13" rx="2"/><path d="M16 8V5a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h2"/>',
  open: '<path d="M14 4h6v6M20 4l-9 9"/><path d="M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"/>',
  trash: '<path d="M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3"/>',
  props: '<path d="M4 6h16M4 12h16M4 18h10"/>',
  pin: '<path d="M9 4h6l-1 6 4 4H6l4-4z"/><path d="M12 14v7"/>',
};
const svg = (k) => `<svg viewBox="0 0 24 24">${P[k] || P.file}</svg>`;
const EXT = {
  image: /\.(png|jpe?g|gif|bmp|webp|tiff?|ico|svg|heic|avif)$/i,
  code: /\.(js|ts|tsx|jsx|rs|py|c|cpp|h|cs|java|go|rb|php|html|css|json|ya?ml|toml|sh|ps1|md|xml|sql|lua|kt|swift)$/i,
  zip: /\.(zip|rar|7z|tar|gz|bz2|xz|zst|iso)$/i,
  video: /\.(mp4|mkv|mov|avi|webm|wmv|flv|m4v)$/i,
  audio: /\.(mp3|wav|flac|ogg|m4a|aac|opus|wma)$/i,
  exe: /\.(exe|msi|bat|cmd|lnk|appimage|sh|deb|rpm)$/i,
  pdf: /\.pdf$/i,
};
const THUMB = /\.(png|jpe?g|gif|bmp|webp|ico|svg|avif)$/i;

const iconUrl = (p) => (info.os === 'windows' ? 'http://icon.localhost/' : 'icon://localhost/') + encodeURIComponent(p);
// real shell icon; on failure swap in the glyph
const realIcon = (p, glyph, cls = '') =>
  `<img class="${cls}" src="${p}" draggable="false" onerror="this.outerHTML=this.dataset.g" data-g="${svg(glyph).replace(/"/g, '&quot;')}">`;

function glyphFor(p) {
  for (const [k, re] of Object.entries(EXT)) if (re.test(p)) return k;
  return 'file';
}

function iconFor(it) {
  const p = it.path || '';
  switch (it.kind) {
    case 'app': return realIcon(iconUrl(p), 'app');
    case 'dir': return realIcon(iconUrl(p), 'folder');
    case 'calc': return '<span class="calc">=</span>';
    case 'web': return svg('web');
    case 'url': return svg('link');
    case 'shell': return svg('shell');
    case 'sys': return svg('power');
    case 'hint': return svg('slash');
    case 'info': return svg('info');
  }
  if (THUMB.test(p)) return realIcon(convertFileSrc(p), 'image', 'thumb');
  return realIcon(iconUrl(p), glyphFor(p));
}

// ---------- text helpers ----------
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
function highlight(title) {
  const terms = input.value.replace(/^\/(img|pdf)\b/, '').toLowerCase().split(/\s+/).filter((t) => t.length > 0);
  let out = '', i = 0;
  const low = title.toLowerCase();
  while (i < title.length) {
    const t = terms.find((t) => low.startsWith(t, i));
    if (t) { out += `<b>${esc(title.slice(i, i + t.length))}</b>`; i += t.length; }
    else out += esc(title[i++]);
  }
  return out;
}
const snippet = (s) => esc(s).replace(/«/g, '<mark>').replace(/»/g, '</mark>');

// ---------- actions menu ----------
function actionsFor(it) {
  const win = info.os === 'windows';
  const p = it.path || '';
  const A = [];
  const add = (id, title, sub, key, icon, confirm = false) => A.push({ id, title, sub, key, icon, confirm });
  if (!['app', 'file', 'dir', 'img', 'pdf'].includes(it.kind)) {
    add('open', it.title, it.sub, 'Enter', 'open', it.confirm);
    if (p) add('copy', 'Copy', p, null, 'copy');
    return A;
  }
  const storeApp = p.startsWith('shell:');
  const runnable = it.kind === 'app' || /\.(exe|lnk|bat|cmd|msi|ps1|appref-ms)$/i.test(p);
  // same order as Flow Launcher's context menu
  add('open', 'Open', p, 'Enter', 'open');
  if (!storeApp) add('terminal', win ? 'Open PowerShell here' : 'Open terminal here', 'Open a terminal in this folder', null, 'shell');
  if (!storeApp) add('folder', 'Open containing folder', 'Open the location that contains this item', 'Ctrl+Enter', 'folder');
  if (!storeApp && it.kind !== 'app') add('quick', win ? 'Add to Quick Access' : 'Add to bookmarks', 'Pin it in the file manager sidebar', null, 'pin');
  if (!storeApp) add('copy_path', 'Copy path', 'Copy the full path to the clipboard', 'Ctrl+C', 'copy');
  add('copy_name', 'Copy name', 'Copy the name to the clipboard', null, 'copy');
  if (!storeApp && it.kind !== 'dir' && (win ? runnable : !/\.[^/]*$/.test(p))) add('admin', win ? 'Run as administrator' : 'Run as root (pkexec)', 'Elevated', 'Ctrl+Shift+Enter', 'shield');
  if (win && !storeApp && it.kind !== 'dir' && it.kind !== 'app') add('openwith', 'Open with…', 'Pick which app opens it', null, 'open');
  if (win && !storeApp) add('props', 'Properties', 'Windows file properties', null, 'props');
  if (!storeApp && it.kind !== 'app') add('trash', win ? 'Move to Recycle Bin' : 'Move to Trash', 'You can restore it from there', null, 'trash', true);
  return A;
}

// ---------- rendering ----------
const rows = () => (menu ? menu.acts : items);
const cur = () => (menu ? menu.sel : sel);
function setCur(i) { if (menu) menu.sel = i; else sel = i; }

let shownRows = 0; // rows on screen before this render, to animate only a list that just appeared
function render() {
  const rs = rows();
  const animate = shownRows === 0 || menuChanged;
  menuChanged = false;
  list.innerHTML = '';
  rs.forEach((r, i) => {
    const el = document.createElement('div');
    el.className = 'row' + (i === cur() ? ' sel' : '') + (animate && i < 10 ? ' fresh' : '');
    if (animate) el.style.animationDelay = `${Math.min(i, 9) * 14}ms`;
    el.setAttribute('role', 'option');
    el.setAttribute('aria-selected', i === cur());
    let title, sub, ic, warn = false;
    if (menu) {
      ic = svg(r.icon); title = esc(r.title); sub = esc(r.sub);
    } else {
      ic = iconFor(r);
      title = ['file', 'dir', 'app', 'img', 'pdf'].includes(r.kind) ? highlight(r.title) : esc(r.title);
      sub = r.kind === 'img' || r.kind === 'pdf' ? snippet(r.sub) : esc(r.sub);
    }
    if (armed === r) { sub = 'Press Enter again to confirm'; warn = true; }
    const badge = i < 9 && !(r.kind === 'info') ? `<kbd>Alt+${i + 1}</kbd>` : '';
    const subEl = sub ? `<div class="s${warn ? ' warn' : ''}">${sub}</div>` : '';
    el.innerHTML = `<div class="ic">${ic}</div><div class="tx"><div class="t">${title}</div>${subEl}</div>${badge}`;
    el.addEventListener('mousemove', (e) => {
      // Chromium fires mousemove when rows change under a still pointer; only real movement selects
      if (e.screenX === lastMouse[0] && e.screenY === lastMouse[1]) return;
      lastMouse = [e.screenX, e.screenY];
      if (cur() !== i) { setCur(i); paintSel(); }
    });
    el.addEventListener('click', (e) => (menu ? doAct(i) : activate(i, e)));
    el.addEventListener('contextmenu', (e) => { e.preventDefault(); if (!menu) { sel = i; openMenu(); } });
    list.appendChild(el);
  });
  list.hidden = rs.length === 0;
  shownRows = rs.length;
  box.classList.toggle('has-rows', rs.length > 0);
  renderGhost();
  renderFoot();
  fit();
}

function paintSel() {
  [...list.children].forEach((el, i) => { el.classList.toggle('sel', i === cur()); el.setAttribute('aria-selected', i === cur()); });
  list.children[cur()]?.scrollIntoView({ block: 'nearest' });
}

// footer only appears when there is something to say
function renderFoot() {
  const msg = error || info.hotkeyError || '';
  statusEl.className = msg ? 'err' : '';
  statusEl.textContent = msg || (menu ? `Actions for ${menu.item.title}` : '');
  hintsEl.textContent = menu ? '↵ run · ← back' : '';
  foot.hidden = !(msg || menu);
}

// inline completion like Flow: "va" → "va|LORANT"
function completion() {
  const q = input.value, it = items[0];
  if (menu || !q || !it || !['app', 'file', 'dir'].includes(it.kind)) return '';
  return it.title.toLowerCase().startsWith(q.toLowerCase()) ? it.title.slice(q.length) : '';
}
function renderGhost() {
  const rest = completion();
  ghost.innerHTML = rest ? `${esc(input.value)}<span>${esc(rest)}</span>` : '';
}

function fit() {
  requestAnimationFrame(() => invoke('resize', { h: document.getElementById('box').getBoundingClientRect().height }));
}

// ---------- behaviour ----------
async function run() {
  const my = ++seq;
  const q = input.value;
  error = '';
  renderGhost();
  const ask = (files) => invoke('search', { q, files }).catch((e) => { error = String(e); return []; });
  // apps/calc/commands come back instantly; file hits follow a few ms later
  const fast = await ask(false);
  if (my !== seq) return; // a newer keystroke already answered
  items = fast; sel = 0; menu = null; armed = null;
  render();
  if (!q.trim() || /^(\/|>|g )/.test(q.trimStart())) return;
  const full = await ask(true);
  if (my !== seq) return;
  const keep = items[sel]?.path;
  items = full;
  sel = Math.max(0, sel && keep ? full.findIndex((i) => i.path === keep) : 0);
  render();
}

async function act(item, action) {
  error = '';
  try { await invoke('act', { item, action, q: input.value }); armed = null; }
  catch (e) { error = String(e); renderFoot(); }
}

function activate(i, e = {}) {
  const it = items[i];
  if (!it || it.kind === 'info') return;
  sel = i;
  if (it.kind === 'hint') { input.value = it.path; input.focus(); return run(); }
  if (e.ctrlKey && e.shiftKey) return act(it, 'admin');
  if (e.ctrlKey) return act(it, 'folder');
  if (e.shiftKey) return openMenu();
  if (it.confirm && armed !== it) { armed = it; return render(); }
  act(it, 'open');
}

function openMenu() {
  const it = items[sel];
  if (!it || it.kind === 'info' || it.kind === 'hint') return;
  menu = { item: it, acts: actionsFor(it), sel: 0 };
  menuChanged = true;
  armed = null;
  render();
}

function doAct(i) {
  const a = menu?.acts[i];
  if (!a) return;
  menu.sel = i;
  if (a.confirm && armed !== a) { armed = a; return render(); }
  act(menu.item, a.id);
}

function move(d) {
  const n = rows().length;
  if (!n) return;
  setCur((cur() + d + n) % n);
  armed = null;
  paintSel();
}

input.addEventListener('input', run);

document.addEventListener('keydown', (e) => {
  const k = e.key;
  if (k === 'Escape') {
    e.preventDefault();
    if (menu) { menu = null; armed = null; render(); }
    else if (input.value) { input.value = ''; run(); }
    else invoke('hide');
  } else if (k === 'ArrowDown') { e.preventDefault(); move(1); }
  else if (k === 'ArrowUp') { e.preventDefault(); move(-1); }
  else if (k === 'PageDown') { e.preventDefault(); move(Math.min(7, rows().length - 1 - cur()) || 0); }
  else if (k === 'PageUp') { e.preventDefault(); move(-Math.min(7, cur())); }
  else if ((k === 'Tab' || k === 'ArrowRight') && completion() && input.selectionStart === input.value.length) {
    e.preventDefault();
    input.value += completion();
    run();
  } else if (k === 'Tab') {
    e.preventDefault();
    const it = items[sel];
    if (!menu && it?.kind === 'hint') { input.value = it.path; run(); }
    else move(e.shiftKey ? -1 : 1);
  } else if (e.altKey && /^[1-9]$/.test(k)) {
    e.preventDefault();
    const i = +k - 1;
    if (menu) doAct(i); else activate(i, {});
  } else if (k === 'Enter') {
    e.preventDefault();
    if (menu) doAct(menu.sel);
    else if (e.shiftKey && !e.ctrlKey) openMenu();
    else activate(sel, e);
  } else if (k === 'ArrowRight' && !menu && items.length && input.selectionStart === input.value.length) {
    e.preventDefault(); openMenu();
  } else if (k === 'ArrowLeft' && menu) {
    e.preventDefault(); menu = null; armed = null; render();
  } else if ((e.ctrlKey || e.metaKey) && k.toLowerCase() === 'c' && input.selectionStart === input.selectionEnd) {
    const it = menu ? menu.item : items[sel];
    if (it?.path) { e.preventDefault(); act(it, it.kind === 'calc' ? 'copy' : 'copy_path'); }
  }
});

// every summon starts empty (cleared on hide too, so the old query never flashes)
function reset() {
  seq++;
  input.value = '';
  items = []; sel = 0; menu = null; armed = null; error = '';
  render();
}
window.addEventListener('blur', reset);

listen('shown', async () => {
  reset();
  box.classList.remove('enter');
  void box.offsetWidth; // restart the open animation
  box.classList.add('enter');
  input.focus();
  info = await invoke('info').catch(() => info);
  renderFoot();
});

// theme, shape and size from Settings, live
let look = null;
const paint = (l) => { look = l; SeekThemes.apply(l, invoke); };
invoke('look_get').then(paint).catch(() => {});
listen('look', (e) => paint(e.payload));
SeekThemes.follow(() => look, invoke);

invoke('info').then((i) => { info = i; document.documentElement.classList.add(i.os); render(); });
