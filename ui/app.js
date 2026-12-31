const { invoke } = window.__TAURI__.core;
const { Value, bloom } = window.SeekMotion;
const { listen } = window.__TAURI__.event;

const input = document.getElementById('q');
const list = document.getElementById('list');
const glider = document.getElementById('glider');
const statusEl = document.getElementById('status');
const doBtn = document.getElementById('do');
const moreBtn = document.getElementById('more');
const ghost = document.getElementById('ghost');
const foot = document.getElementById('foot');
const box = document.getElementById('box');

let items = [];      // search results
let sel = 0;
let menu = null;     // { item, acts, sel } while the actions menu is open
let armed = null;    // row waiting for a second Enter to confirm
let seq = Date.now(); // not 0: the backend skips anything older than the newest it has seen, also after a page reload
let info = { os: 'windows', icons: true };
let prompt = null;   // the Wi-Fi network whose password is being typed
let busy = '';       // "Connecting to…" while Windows works on it
let error = '';
let lastMouse = [0, 0];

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
  gone: '<path d="M4 7h16M6 7l1 13h10l1-13M9 7V4h6v3M10 11.5l4 5M14 11.5l-4 5"/>',
  props: '<path d="M4 6h16M4 12h16M4 18h10"/>',
  clip: '<rect x="5" y="4" width="14" height="17" rx="2"/><path d="M9 4V3h6v1M9 10h6M9 14h6"/>',
  text: '<path d="M4 6h16M4 10h16M4 14h10M4 18h7"/>',
  emoji: '<circle cx="12" cy="12" r="9"/><path d="M8.5 14.5a4.5 4.5 0 0 0 7 0M9 9.5h.01M15 9.5h.01"/>',
  wifi: '<path d="M2.5 9.5a14 14 0 0 1 19 0M6 13.2a9 9 0 0 1 12 0M9.4 16.8a4 4 0 0 1 5.2 0M12 20h.01"/>',
  nowifi: '<path d="M3 3l18 18M8.5 11.4A9 9 0 0 0 6 13.2M2.5 9.5a14 14 0 0 1 4-2.5M11 5.8a14 14 0 0 1 10.5 3.7M15 11.5a9 9 0 0 1 3 1.7M9.4 16.8a4 4 0 0 1 5.2 0M12 20h.01"/>',
  key: '<circle cx="8" cy="15" r="4.5"/><path d="m11.2 11.8 8.3-8.3M16 7l3 3"/>',
  hide: '<path d="M3 3l18 18M10.5 5.2A10 10 0 0 1 21 12a13 13 0 0 1-2.2 3.2M6.5 6.8A13 13 0 0 0 3 12a10 10 0 0 0 13.5 5.3"/>',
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
const iconUrl = (p) => (info.os === 'windows' ? 'http://icon.localhost/' : 'icon://localhost/') + encodeURIComponent(p);
// real shell icon; on failure swap in the glyph
const realIcon = (p, glyph, cls = '') => !info.icons ? svg(glyph) :
  `<img class="${cls}" src="${p}" draggable="false" data-g="${svg(glyph).replace(/"/g, '&quot;')}">`;

// here and not in an onerror attribute, which the page's CSP forbids; error events don't bubble, so on their way down
document.addEventListener('error', (e) => { if (e.target.dataset?.g) e.target.outerHTML = e.target.dataset.g; }, true);

function glyphFor(p) {
  for (const [k, re] of Object.entries(EXT)) if (re.test(p)) return k;
  return 'file';
}

const COMMANDS = { '/img ': 'image', '/pdf ': 'pdf', '/clip ': 'clip', '/emoji ': 'emoji', '/wifi ': 'wifi', '> ': 'shell', 'g ': 'web' };
const SYS = { 'wifi-on': 'wifi', 'wifi-off': 'nowifi', 'wifi-settings': 'props', 'location-settings': 'props', settings: 'props', ossettings: 'props' };
// bars by signal strength, a lock if it needs a password
function wifiIcon(state) {
  const bars = parseInt(state) || 0;
  const arc = ['M9.4 16.8a4 4 0 0 1 5.2 0', 'M6 13.2a9 9 0 0 1 12 0', 'M2.5 9.5a14 14 0 0 1 19 0'];
  const on = state.includes(' on') ? ' class="on"' : '';
  return `<svg viewBox="0 0 24 24"${on}><path d="M12 20h.01"/>${arc.map((d, i) => `<path d="${d}"${bars > i + 1 ? '' : ' opacity=".25"'}/>`).join('')}</svg>${state.includes('secure') ? '<svg class="lock" viewBox="0 0 12 12"><rect x="2" y="5" width="8" height="6" rx="1.5"/><path d="M4 5V3.6a2 2 0 0 1 4 0V5"/></svg>' : ''}`;
}

function iconFor(it) {
  const p = it.path || '';
  switch (it.kind) {
    case 'app': return realIcon(iconUrl(p), 'app');
    case 'dir': return realIcon(iconUrl(p), 'folder');
    case 'calc': return '<span class="calc">=</span>';
    case 'web': return SeekLogos.of(it.icon || p) || svg('web');
    case 'url': return SeekLogos.of(p) || svg('link');
    case 'wifi': return wifiIcon(it.icon || '');
    case 'shell': return svg('shell');
    case 'sys': return svg(SYS[p] || 'power');
    case 'hint': return SeekLogos.of(it.icon) || svg(COMMANDS[p] || 'slash');
    case 'info': return svg('info');
    case 'clip': return svg('clip');
    case 'snip': return svg('text');
    case 'emoji': return `<span class="emo">${esc(p)}</span>`;
  }
  if (EXT.image.test(p)) return realIcon(iconUrl(p) + '?preview', 'image', 'thumb');
  return realIcon(iconUrl(p), glyphFor(p));
}

// ---------- text helpers ----------
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
function highlight(title) {
  const terms = input.value.replace(/^\/(img|pdf|clip|emoji|wifi)\b/i, '').toLowerCase().split(/\s+/).filter((t) => t.length > 0);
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
const PASTES = ['clip', 'emoji', 'snip'];
const FILES = ['app', 'file', 'dir', 'img', 'pdf'];
// what Enter does to a result, for the footer
function verb(it) {
  if (PASTES.includes(it.kind)) return info.os === 'windows' ? 'Paste' : 'Copy';
  if (it.kind === 'wifi') return joinable(it) ? 'Connect' : 'Options';
  return { calc: 'Copy', shell: 'Run', sys: 'Run', hint: 'Choose', web: 'Search', info: '' }[it.kind] ?? 'Open';
}
const joinable = (it) => it.group === 'In range' || it.group === 'Other';
const isSaved = (it) => it.icon.includes('saved') || it.group === 'Connected';
function actionsFor(it) {
  const win = info.os === 'windows';
  const p = it.path || '';
  const A = [];
  const add = (id, title, sub, key, icon, confirm = false) => A.push({ id, title: tr(title), sub: tr(sub), key, icon, confirm });
  if (PASTES.includes(it.kind)) {
    if (win) add('open', 'Paste', 'Into the app you came from', 'Enter', 'clip');
    add('copy', 'Copy', 'Copy it without pasting', null, 'copy');
    if (it.kind === 'clip') add('forget', 'Remove from history', '', null, 'trash');
    return A;
  }
  if (it.kind === 'wifi') {
    if (joinable(it)) add('open', 'Connect', '', 'Enter', 'wifi');
    if (it.group === 'Connected') add('disconnect', 'Disconnect', '', 'Enter', 'nowifi');
    if (isSaved(it) && it.icon.includes('secure')) add('password', 'Copy password', 'Kept out of clipboard history', null, 'key');
    add('copy', 'Copy name', '', null, 'copy');
    if (isSaved(it)) add('forget', 'Forget network', 'You need the password to join it again', null, 'trash', true);
    return A;
  }
  const unsuggest = () => it.group === 'Suggestions' && add('unsuggest', "Don't suggest this", 'It can come back if you keep using it', null, 'hide');
  if (!FILES.includes(it.kind)) {
    add('open', it.title, it.sub, 'Enter', 'open', it.confirm);
    if (p) add('copy', 'Copy', p, null, 'copy');
    unsuggest();
    return A;
  }
  const storeApp = p.startsWith('shell:');
  const runnable = it.kind === 'app' || /\.(exe|lnk|bat|cmd|msi|ps1|appref-ms)$/i.test(p);
  // same order as Flow Launcher's context menu
  add('open', 'Open', p, 'Enter', 'open');
  if (it.pinned) add('unpin', 'Unpin', 'Take it off the list Seek opens with', 'Ctrl+P', 'pin');
  else add('pin', 'Pin', 'Keep it on the list Seek opens with', 'Ctrl+P', 'pin');
  unsuggest();
  if (!storeApp) add('terminal', win ? 'Open PowerShell here' : 'Open terminal here', 'Open a terminal in this folder', null, 'shell');
  if (!storeApp) add('folder', 'Open containing folder', 'Open the location that contains this item', 'Ctrl+Enter', 'folder');
  if (!storeApp && it.kind !== 'app') add('quick', win ? 'Add to Quick Access' : 'Add to bookmarks', 'Pin it in the file manager sidebar', null, 'pin');
  if (!storeApp) add('copy_path', 'Copy path', 'Copy the full path to the clipboard', 'Ctrl+C', 'copy');
  add('copy_name', 'Copy name', 'Copy the name to the clipboard', null, 'copy');
  if (!storeApp && it.kind !== 'dir' && (win ? runnable : !/\.[^/]*$/.test(p))) add('admin', win ? 'Run as administrator' : 'Run as root (pkexec)', 'Elevated', 'Ctrl+Shift+Enter', 'shield');
  if (win && !storeApp && it.kind !== 'dir' && it.kind !== 'app') add('openwith', 'Open with…', 'Pick which app opens it', null, 'open');
  if (win && !storeApp) add('props', 'Properties', 'Windows file properties', null, 'props');
  if (it.kind === 'app') {
    if (win) add('uninstall', 'Uninstall', 'Remove this app from your PC', null, 'trash', true);
  } else {
    add('trash', win ? 'Move to Recycle Bin' : 'Move to Trash', 'You can restore it from there', 'Del', 'trash', true);
    add('delete', 'Delete permanently', "This can't be undone", 'Shift+Del', 'gone', true);
  }
  return A;
}

// ---------- rendering ----------
const rows = () => (menu ? menu.acts : items);
const cur = () => (menu ? menu.sel : sel);
function setCur(i) { if (menu) menu.sel = i; else sel = i; }

let domRows = [];     // row elements on screen, in order
let rowByKey = new Map();
let wasMenu = false;  // rows animate in only when the list appears or the menu opens/closes, not on every keystroke

function makeRow() {
  const el = document.createElement('div');
  el.className = 'row';
  el.setAttribute('role', 'option');
  el.innerHTML = '<div class="ic"></div><div class="tx"><div class="t"></div><div class="s" hidden></div></div><kbd hidden></kbd>';
  el.addEventListener('mousemove', (e) => {
    // Chromium fires mousemove when rows change under a still pointer; only real movement selects
    if (e.screenX === lastMouse[0] && e.screenY === lastMouse[1]) return;
    lastMouse = [e.screenX, e.screenY];
    if (cur() !== el._i) { setCur(el._i); paintSel(); }
  });
  el.addEventListener('click', (e) => (menu ? doAct(el._i) : activate(el._i, e)));
  el.addEventListener('contextmenu', (e) => { e.preventDefault(); if (!menu) { sel = el._i; openMenu(); } });
  return el;
}

// update a row in place, only touching the parts that changed so icons don't reload while typing
function fillRow(el, r, i) {
  const icEl = el.firstElementChild, txEl = icEl.nextElementSibling;
  const tEl = txEl.firstElementChild, sEl = tEl.nextElementSibling, kEl = txEl.nextElementSibling;
  const p = el._p || (el._p = {});
  let ic, title, sub, warn = false;
  if (menu) {
    ic = svg(r.icon); title = esc(r.title); sub = esc(r.sub);
  } else {
    ic = iconFor(r);
    title = [...FILES, 'clip', 'emoji', 'wifi'].includes(r.kind) ? highlight(r.title) : esc(r.title);
    sub = r.kind === 'img' || r.kind === 'pdf' ? snippet(r.sub) : esc(r.sub);
  }
  if (armed === r) { sub = esc(r.ask || tr('Press Enter again to confirm')); warn = true; }
  if (p.ic !== ic) { p.ic = ic; icEl.innerHTML = ic; }
  if (p.t !== title) { p.t = title; tEl.innerHTML = title; }
  const sKey = sub + (warn ? '\1' : '');
  if (p.s !== sKey) { p.s = sKey; sEl.innerHTML = sub; sEl.className = warn ? 's warn' : 's'; sEl.hidden = !sub; }
  const badge = i < 9 && r.kind !== 'info' ? `Alt+${i + 1}` : '';
  if (p.b !== badge) { p.b = badge; kEl.textContent = badge; kEl.hidden = !badge; }
}

const heads = {};      // group name → heading element
function headFor(name) {
  if (!heads[name]) {
    heads[name] = document.createElement('div');
    heads[name].className = 'head';
    heads[name].textContent = tr(name);
  }
  return heads[name];
}

function render() {
  const rs = rows();
  const old = rowByKey;
  const next = new Map();
  const els = [];
  const flow = [];    // rows plus the headings between them
  const seen = new Map();
  let fresh = 0;
  // where the rows are on screen, to let those that stay glide to their new places
  const was = new Map(domRows.map((el) => [el, el.offsetTop + (el._y ? el._y.now()[0] : 0)]));
  const animate = domRows.length === 0 || wasMenu !== !!menu;
  // the actions come in from the right, the results back from the left
  list.style.setProperty('--from', menu ? '18px, 0' : wasMenu ? '-18px, 0' : '0, 12px');
  wasMenu = !!menu;
  rs.forEach((r, i) => {
    let k = menu ? `m:${r.id}` : `${r.kind}\0${r.path || r.title}`;
    const n = seen.get(k) || 0; seen.set(k, n + 1);
    if (n) k += `\0${n}`;
    let el = old.get(k);
    const isNew = !el;
    if (el) old.delete(k); else el = makeRow();
    el._i = i;
    fillRow(el, r, i);
    if (isNew && animate) {
      // first time this row is shown: fade/slide it in, staggered a little
      el.classList.add('fresh');
      el.style.animationDelay = `${Math.min(fresh++, 9) * 16}ms`;
      el.addEventListener('animationend', (e) => { if (e.animationName === 'rise') { el.classList.remove('fresh'); el.style.animationDelay = ''; } });
    }
    next.set(k, el);
    els.push(el);
    if (!menu && r.group && r.group !== rs[i - 1]?.group) flow.push(headFor(r.group));
    flow.push(el);
  });
  // keyed reorder without detaching rows that stayed put
  let ref = glider.nextSibling;
  for (const el of flow) {
    if (el === ref) ref = ref.nextSibling;
    else list.insertBefore(el, ref);
  }
  while (ref) { const n = ref.nextSibling; ref.remove(); ref = n; }
  rowByKey = next;
  domRows = els;
  list.hidden = rs.length === 0;
  if (!rs.length) list.scrollTop = 0;
  box.classList.toggle('has-rows', rs.length > 0);
  renderGhost();
  if (!animate) glide(was);
  paintSel(!(rs.length && (fresh === rs.length || animate)));
  if (animate) scrollToSel();
  fit();
}

// `el` moves from where it is to `x` on a spring; `css` turns the number into a transform
function spring(el, value, x, css) {
  const way = value.go(x, 'follow');
  el._move?.cancel();
  el._move = way && el.animate([{ transform: css(way.from) }, { transform: css(x) }], way);
}

function glide(was) {
  const seen = list.scrollTop + list.clientHeight;
  for (const [el, y] of was) {
    if (!el.isConnected || (y > seen && el.offsetTop > seen)) continue;
    const off = y - el.offsetTop, [now, v] = el._y ? el._y.now() : [0, 0];
    if (Math.abs(off - now) < 0.5) continue; // its place hasn't changed
    el._y ||= new Value();
    Object.assign(el._y, { target: off, spring: null });
    if (v) Object.assign(el._y, { spring: SeekMotion.SPRINGS.follow, d: 0, v, start: performance.now() }); // keep the speed
    spring(el, el._y, 0, (y) => `translateY(${y}px)`);
  }
}

const gliderY = new Value();
function placeGlider(live) {
  const el = domRows[cur()];
  if (!el) { glider.style.opacity = '0'; return; }
  // offsets, not getBoundingClientRect: a row still sliding in would be measured a few px too low
  glider.style.width = `${el.offsetWidth}px`;
  const css = (y) => `translate(${el.offsetLeft}px, ${y}px)`;
  if (!live) gliderY.set(el.offsetTop);
  if (gliderY.target !== el.offsetTop || !live) spring(glider, gliderY, el.offsetTop, css);
  glider.style.transform = css(el.offsetTop);
  glider.style.opacity = '1';
}

function paintSel(live = true) {
  domRows.forEach((el, i) => {
    const on = i === cur();
    el.classList.toggle('sel', on);
    el.setAttribute('aria-selected', on);
  });
  placeGlider(live);
  renderFoot();
}

// only for the keyboard and the actions menu: hovering a half-visible row must not move the list under the mouse
function scrollToSel() {
  if (cur() === 0) list.scrollTop = 0; // with the heading above it
  else domRows[cur()]?.scrollIntoView({ block: 'nearest' });
}

// what Enter and Ctrl+K do right now, or what went wrong
function renderFoot() {
  const bad = !busy && tr(error || info.hotkeyError || '');
  const msg = bad || busy || (prompt ? tr('Password for {0}', prompt.title) : '');
  statusEl.className = bad ? 'err' : '';
  statusEl.textContent = msg || (menu ? tr('Actions for {0}', menu.item.title) : '');
  const it = items[sel];
  const v = tr(busy ? '' : prompt ? 'Join' : menu ? 'Run' : it ? verb(it) : '');
  doBtn.hidden = !v;
  if (doBtn._v !== v) { doBtn._v = v; doBtn.innerHTML = `${v} <kbd>↵</kbd>`; }
  moreBtn.hidden = !!busy || (!menu && !prompt && !canMenu(it));
  const more = prompt ? tr(input.type === 'password' ? 'Show password' : 'Hide password') : menu ? `${tr('Back')} <kbd>Esc</kbd>` : `${tr('Actions')} <kbd>Ctrl</kbd><kbd>K</kbd>`;
  if (moreBtn._v !== more) { moreBtn._v = more; moreBtn.innerHTML = more; }
  foot.hidden = !(msg || rows().length);
}

// inline completion like Flow: "va" → "va|LORANT"
function completion() {
  const q = input.value, it = items[0];
  if (prompt || menu || !q || !it || !['app', 'file', 'dir'].includes(it.kind)) return '';
  return it.title.toLowerCase().startsWith(q.toLowerCase()) ? it.title.slice(q.length) : '';
}
function renderGhost() {
  const rest = completion();
  ghost.innerHTML = rest ? `${esc(input.value)}<span>${esc(rest)}</span>` : '';
}

const tall = new Value(52);  // height of the glass
let open = false, clip = null, settled = 0;
/** Make the window as tall as the page. `now`: without moving there. */
function fit(now = false) {
  requestAnimationFrame(() => {
    const h = box.offsetHeight;
    if (!info.glass) return invoke('resize', { h, keep: false, spring: null });
    if (h === tall.target && open && !now) return; // there, or on the way
    const from = tall.now()[0];
    const way = open && !now ? tall.go(h, h > from ? 'panel' : 'retreat') : (tall.set(h), null);
    clearTimeout(settled); clip?.cancel(); clip = null;
    const shrinks = !!way && h < from;
    const sent = invoke('resize', { h, keep: shrinks, spring: way && { from: way.from, speed: way.speed, omega: way.omega, zeta: way.zeta } });
    // growing: nothing shows below the edge of the glass. Shrinking: the window follows when the glass has arrived
    if (shrinks) settled = setTimeout(() => fit(true), way.duration);
    else if (way) {
      const a = clip = box.animate([{ clipPath: `inset(0 0 ${h - way.from}px 0)` }, { clipPath: 'inset(0 0 0 0)' }], way);
      a.pause(); // until the glass has set out, or the text would run ahead of it
      const go = () => { if (clip === a) a.play(); };
      sent.then(go, go);
    }
  });
}

// ---------- behaviour ----------
async function run() {
  const my = ++seq;
  const q = input.value;
  error = '';
  renderGhost();
  const ask = (files) => invoke('search', { q, files, seq: my }).catch((e) => { error = String(e); return []; });
  let first = true; // a new keystroke selects the top hit; a later refresh keeps what the user arrowed to
  const show = (found) => {
    const keep = !first && sel && items[sel]?.path;
    if (first) list.scrollTop = 0;
    first = false;
    items = found; menu = null; armed = null;
    sel = Math.max(0, keep ? found.findIndex((i) => i.path === keep) : 0);
    render();
  };
  const withFiles = q.trim() && !/^(\/|>|g )/i.test(q.trimStart());
  // both at once: apps/calc/commands answer instantly, file hits a few ms later
  const fullP = withFiles ? ask(true) : null;
  const fast = await ask(false);
  if (my !== seq) return; // a newer keystroke already answered
  if (!fullP) return show(fast);
  // usually the files are quick too: then render once, so the list doesn't shrink and regrow on every keystroke
  const full = await Promise.race([fullP, new Promise((r) => setTimeout(() => r(null), 60))]);
  if (my !== seq) return;
  if (full) return show(full);
  // files are slow this time: show apps now, keeping the earlier file rows that still match so the list holds its height
  const terms = q.toLowerCase().split(/\s+/).filter(Boolean);
  const old = items.filter((i) => (i.kind === 'file' || i.kind === 'dir') && terms.every((t) => i.title.toLowerCase().includes(t)));
  const web = fast.filter((i) => i.kind === 'web');
  show([...fast.filter((i) => i.kind !== 'web'), ...old, ...web]);
  const late = await fullP;
  if (my !== seq) return;
  show(late);
}

async function act(item, action, q = input.value) {
  if (busy) return;
  error = ''; armed = null;
  const wifi = action !== 'password' && action !== 'copy' && (item.kind === 'wifi' || item.path === 'wifi-on' || item.path === 'wifi-off');
  if (wifi) {
    busy = { open: item.kind === 'wifi' ? tr('Connecting to {0}…', item.title) : tr('One moment…'), join: tr('Connecting to {0}…', item.title), disconnect: tr('Disconnecting…'), forget: tr('Forgetting…') }[action];
    menu = null;
    render();
  }
  let failed = '';
  if (action === 'uninstall') { busy = tr('Uninstalling {0}…', item.title); renderFoot(); }
  try { await invoke('act', { item, action, q }); }
  catch (e) { failed = String(e); }
  busy = '';
  if (wifi && !failed) endPrompt();
  // these leave the bar open and change the list
  if (wifi && !prompt) await refresh();
  else if (!failed && (action === 'trash' || action === 'delete')) { // the file index hears about it a moment later
    items = items.filter((i) => i.path !== item.path);
    sel = Math.min(sel, Math.max(0, items.length - 1)); menu = null;
    render();
  }
  else if (!failed && ['pin', 'unpin', 'forget', 'unsuggest'].includes(action)) await run();
  error = failed;
  renderFoot(); fit();
}

// ask the same question again without moving the selection
async function refresh() {
  const my = ++seq;
  const found = await invoke('search', { q: input.value, files: false, seq: my }).catch(() => null);
  if (!found || my !== seq || menu || prompt || armed) return;
  const at = found.findIndex((i) => i.path === items[sel]?.path);
  items = found; sel = Math.max(0, at);
  render();
}
// networks come and go, and a scan takes a few seconds to fill the list
setInterval(() => { if (/^\s*\/wifi\b/i.test(input.value) && !menu && !prompt && !busy && !armed && document.hasFocus()) refresh(); }, 2500);

// the search box becomes the password box
function askPassword(it) {
  ++seq; // drop answers still on their way
  prompt = { ...it, back: input.value };
  input.value = ''; input.type = 'password'; input.placeholder = tr('Password for {0}', it.title);
  items = []; menu = null; error = '';
  render();
}
function endPrompt() {
  if (!prompt) return false;
  input.value = prompt.back; input.type = 'text'; input.placeholder = tr(PLACEHOLDER);
  prompt = null;
  return true;
}
function join() {
  if (input.value) act(prompt, 'join');
}

function activate(i, e = {}) {
  const it = items[i];
  if (!it || it.kind === 'info') return;
  sel = i;
  if (it.kind === 'hint') { input.value = it.path; input.focus(); return run(); }
  if (e.ctrlKey && FILES.includes(it.kind)) return act(it, e.shiftKey ? 'admin' : 'folder');
  if (e.shiftKey) return openMenu();
  if (it.kind === 'wifi') {
    if (!joinable(it)) return openMenu();
    if (it.icon.includes('secure') && !it.icon.includes('saved')) return askPassword(it);
  }
  if (it.confirm && armed !== it) { armed = it; return render(); }
  act(it, 'open');
}

const canMenu = (it) => !!it && it.kind !== 'info' && it.kind !== 'hint';
function closeMenu() { menu = null; armed = null; render(); }
function openMenu() {
  const it = items[sel];
  if (!canMenu(it)) return;
  menu = { item: it, acts: actionsFor(it), sel: 0 };
  armed = null;
  render();
}

function doAct(i) {
  const a = menu?.acts[i];
  if (!a) return;
  menu.sel = i;
  if (a.confirm && armed !== a) {
    armed = a;
    if (a.id !== 'uninstall') return render();
    const m = menu; // say which program it is: an app can be part of a bigger one
    return invoke('uninstall_name', { item: m.item }).catch(() => null).then((name) => {
      a.ask = name ? tr('Uninstalls {0}. Press Enter again', name) : tr("Press Enter again to find it in Windows' list of apps");
      if (menu === m && armed === a) render();
    });
  }
  if (a.id === 'uninstall' && !a.ask) return; // still looking it up
  if (menu.item.kind === 'wifi' && a.id === 'open') { const it = menu.item; menu = null; sel = Math.max(0, items.indexOf(it)); return activate(sel); }
  act(menu.item, a.id);
}

function move(d) {
  const n = rows().length;
  if (!n) return;
  setCur((cur() + d + n) % n);
  armed = null;
  paintSel();
  scrollToSel();
}

const PLACEHOLDER = input.placeholder;
input.addEventListener('input', () => { if (prompt) { error = ''; renderFoot(); } else run(); });

document.addEventListener('keydown', (e) => {
  const k = e.key;
  if (prompt) { // typing a password: only these two mean something else
    if (k === 'Enter') { e.preventDefault(); join(); }
    if (k === 'Escape' && !busy) { e.preventDefault(); endPrompt(); run(); }
    return;
  }
  if (k === 'Escape') {
    e.preventDefault();
    if (menu) closeMenu();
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
  } else if (k === 'Delete' && (menu || input.selectionStart === input.value.length)) { // at the end of the text it has nothing to delete there
    const id = e.shiftKey ? 'delete' : 'trash';
    if (!menu) openMenu();
    const i = menu ? menu.acts.findIndex((a) => a.id === id) : -1;
    if (i >= 0) { e.preventDefault(); if (armed !== menu.acts[i]) doAct(i); scrollToSel(); }
  } else if (k === 'ArrowRight' && !menu && items.length && input.selectionStart === input.value.length) {
    e.preventDefault(); openMenu();
  } else if (k === 'ArrowLeft' && menu) {
    e.preventDefault(); closeMenu();
  } else if (e.ctrlKey && k.toLowerCase() === 'k') {
    e.preventDefault(); if (menu) closeMenu(); else openMenu();
  } else if (e.ctrlKey && k.toLowerCase() === 'p') {
    e.preventDefault(); // never the print dialog
    const it = menu ? menu.item : items[sel];
    if (FILES.includes(it?.kind)) act(it, it.pinned ? 'unpin' : 'pin');
  } else if ((e.ctrlKey || e.metaKey) && k.toLowerCase() === 'c' && input.selectionStart === input.selectionEnd) {
    const it = menu ? menu.item : items[sel];
    if (it?.path) { e.preventDefault(); act(it, FILES.includes(it.kind) ? 'copy_path' : 'copy'); }
  }
});

// ---------- drag and drop ----------
// out: a result becomes a real file (or text) for whatever window it is dropped on
const DRAGS = [...FILES, 'clip', 'emoji', 'snip', 'calc', 'web', 'url'];
let press = null, dragging = false;
list.addEventListener('mousedown', (e) => {
  const row = e.target.closest('.row');
  if (row) bloom(row, e);
  const it = e.button === 0 && !menu && row ? items[row._i] : null;
  press = it && DRAGS.includes(it.kind) ? { it, x: e.screenX, y: e.screenY } : null;
});
window.addEventListener('mouseup', () => { press = null; });
window.addEventListener('mousemove', async (e) => {
  if (!press || dragging || !(e.buttons & 1) || Math.hypot(e.screenX - press.x, e.screenY - press.y) < 6) return;
  const { it } = press;
  press = null; dragging = true;
  try { await invoke('drag', { item: it }); }
  catch (err) { error = String(err); renderFoot(); }
  dragging = false;
});
// a drag that ends back on its row must not count as a click
list.addEventListener('click', (e) => { if (dragging) { e.stopPropagation(); e.preventDefault(); } }, true);

// in: files dropped on the bar become results, one file straight with its actions
window.__TAURI__.webview.getCurrentWebview().onDragDropEvent(async ({ payload: d }) => {
  box.classList.toggle('drop', !dragging && !prompt && (d.type === 'enter' || d.type === 'over'));
  if (d.type !== 'drop' || dragging || prompt || busy || !d.paths.length) return;
  const found = await invoke('dropped', { paths: d.paths });
  ++seq; // drop answers still on their way
  input.value = ''; items = found; sel = 0; menu = null; armed = null; error = '';
  if (found.length === 1) openMenu(); else render();
});

// clicks in the footer; mousedown is stopped so the search box keeps the focus
foot.addEventListener('mousedown', (e) => { e.preventDefault(); const b = e.target.closest('button'); if (b) bloom(b, e); });
doBtn.addEventListener('click', () => (prompt ? join() : menu ? doAct(menu.sel) : activate(sel)));
moreBtn.addEventListener('click', () => {
  if (prompt) { input.type = input.type === 'password' ? 'text' : 'password'; renderFoot(); }
  else if (menu) closeMenu();
  else openMenu();
});

// every summon starts with pins and suggestions (loaded on hide too, so the old query never flashes)
function reset() {
  endPrompt();
  input.value = '';
  menu = null; armed = null;
  return run();
}
window.addEventListener('blur', () => {
  open = false;
  box.classList.add('away'); // so the next opening starts from nothing, not from a full bar
  reset();
});
window.addEventListener('focus', () => box.classList.remove('away'));

listen('shown', async () => {
  const ready = reset();
  open = true;
  box.classList.remove('enter', 'away');
  void box.offsetWidth; // restart the open animation
  box.classList.add('enter');
  input.focus();
  await ready;
  const had = info.icons;
  info = await invoke('info').catch(() => info);
  if (info.icons !== had) render(); else renderFoot();
});

// theme, shape and size from Settings, live
let look = null;
const paint = (l) => { look = l; SeekThemes.apply(l, invoke); fit(true); };
invoke('look_get').then(paint).catch(() => {});
listen('look', (e) => paint(e.payload));
SeekThemes.follow(() => look, invoke);

// the language from Settings, live
const speak = (l) => {
  SeekLang.set(l);
  for (const k in heads) delete heads[k];
  if (!prompt) input.placeholder = tr(PLACEHOLDER);
  input.setAttribute('aria-label', tr('Search')); list.setAttribute('aria-label', tr('Results'));
};
listen('lang', (e) => { speak(e.payload); run(); });

invoke('lang_get').then(speak).catch(() => {}).then(() => invoke('info')).then((i) => { info = i; document.documentElement.classList.add(i.os); document.documentElement.classList.toggle('native', i.glass); reset(); });
