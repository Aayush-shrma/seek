// What /storage, /weather, /convert, /emoji, /img, /clip and /timer draw next to the rows. The two-ring chart, its colours and the way a folder's piece opens
// into the new inner ring come from Switchblade's Storage page (MIT, see THIRD-PARTY.md).
window.SeekPanel = (() => {
  const el = document.getElementById('panel'), box = document.getElementById('box');
  const TURN = Math.PI * 2, SIZE = 268, MID = SIZE / 2, HUB = 56, SPLIT = 97, EDGE = 130;
  const DARK = ['#82b2ff', '#00cacd', '#5dcc7a', '#dfa706', '#ff8d6a', '#fc84b6', '#da8ff0', '#a9a5ff', '#00c3f7', '#afbc33'];
  const LIGHT = ['#3f77d5', '#008c8e', '#119245', '#9b7300', '#c4522d', '#bd4c7f', '#9f58b5', '#7369d1', '#0087ac', '#798200'];
  const css = (v) => getComputedStyle(document.documentElement).getPropertyValue(v).trim();
  const light = () => css('color-scheme') === 'light';

  function size(b) {
    if (b < 1024) return `${b} B`;
    let i = 0;
    while (b >= 1023.5 && i < 4) { b /= 1024; i++; }
    return `${b.toLocaleString(document.documentElement.lang, { maximumFractionDigits: b < 10 && i > 1 ? 1 : 0 })} ${['B', 'KB', 'MB', 'GB', 'TB'][i]}`;
  }

  // ---------- storage ----------
  let canvas = null, now = new Map(), goal = new Map(), at = null, frame = 0, picked = '', page = null, on = {};
  const colours = new Map(); // by path, so a folder keeps its colour while the scan moves it up and down the list
  const sep = (p) => (p.includes('\\') ? '\\' : '/');
  const child = (p, name) => (p.endsWith(sep(p)) ? p : p + sep(p)) + name;

  function colour(path) {
    if (!colours.has(path)) {
      const used = [...goal.values()].filter((a) => !a.outer).map((a) => a.c);
      let c = colours.size % 10;
      for (let i = 0; i < 10 && used.includes(c); i++) c = (c + 1) % 10;
      colours.set(path, c);
    }
    return colours.get(path);
  }

  /** Path → piece of a ring: from a0 to a1 (shares of the circle), r0 to r1. */
  function rings(items, total) {
    const out = new Map();
    let a = 0;
    goal = out;
    const known = items.filter((i) => i.data?.bytes);
    // still scanning, sizes and the total are read a moment apart
    total = Math.max(total, known.reduce((n, i) => n + i.data.bytes, 0));
    for (const i of known) {
      const w = i.data.bytes / total;
      if (w < 0.004) continue;
      const c = i.path && out.size < 60 ? colour(i.path) : -1;
      out.set(i.path || `rest:${i.title}`, { a0: a, a1: a + w, r0: HUB, r1: SPLIT - 2, c, o: 1, row: i });
      const inside = i.data.free !== undefined ? [[i.data.bytes - i.data.free, null]] : i.data.inside || [];
      let b = a;
      for (const [bytes, name] of inside) {
        const v = bytes / total;
        if (v < 0.006) break;
        out.set(name === null ? `${i.path}|used` : child(i.path, name), { a0: b, a1: Math.min(b + v, a + w), r0: SPLIT, r1: EDGE, c, o: 0.62, outer: true, row: i, name });
        b += v;
      }
      a += w;
    }
    return out;
  }

  const lerp = (a, b, t) => a + (b - a) * t;
  function mix(from, to, t) {
    const m = {};
    for (const k of ['a0', 'a1', 'r0', 'r1', 'o']) m[k] = lerp(from[k], to[k], t);
    return { ...to, ...m };
  }

  /** Opening a folder: its piece becomes the whole circle, what was around it folds away. Going back is the same, reversed. */
  function squeezed(a, w) {
    const f = (t) => (t <= w.a0 ? 0 : t >= w.a1 ? 1 : (t - w.a0) / (w.a1 - w.a0));
    return { ...a, a0: f(a.a0), a1: f(a.a1), r0: HUB, r1: HUB, o: 0 };
  }

  function move(next, path) {
    const start = performance.now(), was = now, old = at;
    const deeper = old !== null && old !== path && was.has(path) && was.get(path);
    const back = old !== null && old !== path && next.has(old) && next.get(old);
    at = path;
    const way = new Map();
    for (const [k, to] of next) {
      const from = was.get(k)
        || (back && !to.outer ? squeezed(to, back) : deeper && !to.outer ? { ...to, a0: deeper.a1, a1: deeper.a1, r0: SPLIT, r1: EDGE, o: 0 } : { ...to, r0: to.outer ? EDGE : HUB, r1: to.outer ? EDGE : HUB, o: 0 });
      way.set(k, [from, to]);
    }
    const jump = old !== path && !deeper && !back;
    for (const [k, from] of was) {
      if (next.has(k) || from.o < 0.01) continue;
      way.set(k, [from, deeper ? squeezed(from, deeper) : jump || !from.outer ? { ...from, o: 0 } : { ...from, r0: EDGE, r1: EDGE, o: 0 }, true]);
    }
    cancelAnimationFrame(frame);
    const time = SeekMotion.still() ? 0 : old === path ? 260 : 420;
    const step = () => {
      const t = time ? Math.min(1, (performance.now() - start) / time) : 1;
      const e = t < 1 ? 1 - Math.pow(1 - t, 3) * (1 + 3 * t * (1 - t)) : 1;
      now = new Map();
      for (const [k, [from, to, leaves]] of way) if (!(leaves && t === 1)) now.set(k, mix(from, to, e));
      paint();
      if (t < 1) frame = requestAnimationFrame(step);
    };
    step();
  }

  function sector(g, a) {
    // a round pen around a smaller piece makes rounded corners, and the gap
    const pen = 3, gap = 2.6;
    const r0 = a.r0 + pen / 2, r1 = a.r1 - pen / 2, full = a.a1 - a.a0 > 0.9999;
    const cut = (r) => (full ? 0 : gap / Math.max(r, 1));
    const from = a.a0 * TURN - Math.PI / 2, to = a.a1 * TURN - Math.PI / 2;
    g.beginPath();
    if (r1 <= r0 || to - from <= 2 * cut(r0) + 0.002) { // too thin for that: a plain sliver
      if (a.r1 - a.r0 < 0.5 || to - from < 0.004) return false;
      g.arc(MID, MID, a.r1, from + 0.002, to - 0.002); g.arc(MID, MID, a.r0, to - 0.002, from + 0.002, true); g.closePath(); g.fill();
      return true;
    }
    g.arc(MID, MID, r1, from + cut(r1), to - cut(r1));
    if (full) { g.closePath(); g.moveTo(MID + r0 * Math.cos(to), MID + r0 * Math.sin(to)); }
    g.arc(MID, MID, r0, to - cut(r0), from + cut(r0), true);
    g.closePath();
    g.lineWidth = pen; g.lineJoin = 'round';
    g.fill(); g.stroke();
    return true;
  }

  function paint() {
    if (!canvas) return;
    const dpr = devicePixelRatio || 1;
    if (canvas.width !== Math.round(SIZE * dpr)) canvas.width = canvas.height = Math.round(SIZE * dpr);
    const g = canvas.getContext('2d'), pal = light() ? LIGHT : DARK, bg = css('--bg'), dim = css('--dim');
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, SIZE, SIZE);
    for (const [k, a] of now) {
      if (a.o < 0.01) continue;
      const own = a.c < 0 ? dim : pal[a.c];
      const lit = picked && (k === picked || a.row?.path === picked);
      // solid colours: overlapping see-through ones would show their seams
      const share = a.c < 0 ? 35 : a.outer ? (lit ? 80 : 58) : lit || !picked ? 100 : 84;
      g.globalAlpha = Math.min(1, a.o * (a.outer ? 1.6 : 1));
      g.fillStyle = g.strokeStyle = `color-mix(in srgb, ${own} ${share}%, ${bg})`;
      sector(g, a);
    }
    g.globalAlpha = 1;
    const mark = picked && now.get(picked);
    if (mark && mark.c >= 0) { // the line inside the hub that follows the selection
      g.beginPath(); g.strokeStyle = pal[mark.c]; g.lineWidth = 2.2; g.lineCap = 'round';
      const cut = Math.min(0.05, (mark.a1 - mark.a0) * TURN / 3);
      g.arc(MID, MID, HUB - 4.5, mark.a0 * TURN - Math.PI / 2 + cut, mark.a1 * TURN - Math.PI / 2 - cut); g.stroke();
    }
  }

  function hub(it) {
    const h = el.querySelector('.hub');
    if (!h || !page) return;
    const own = it?.data?.bytes !== undefined && it.path !== '';
    const [a, b] = own ? [size(it.data.bytes), it.title] : [size(page.total), page.path ? page.path.split(/[\\/]/).filter(Boolean).pop() || page.path : tr('All drives')];
    if (h._a !== a + b) { h._a = a + b; h.firstElementChild.textContent = a; h.lastElementChild.textContent = b; }
  }

  function hit(e) {
    const r = canvas.getBoundingClientRect(), s = SIZE / r.width;
    const x = (e.clientX - r.left) * s - MID, y = (e.clientY - r.top) * s - MID, d = Math.hypot(x, y);
    if (d < HUB) return 'hub';
    let t = Math.atan2(x, -y) / TURN;
    if (t < 0) t += 1;
    for (const [k, a] of goal) if (d >= a.r0 && d < a.r1 + 2 && t >= a.a0 && t < a.a1) return { k, ...a };
    return null;
  }

  function storage(items) {
    page = items[items.length - 1].data.page;
    if (!canvas) {
      el.innerHTML = `<canvas style="width:${SIZE}px;height:${SIZE}px" aria-hidden="true"></canvas><div class="hub"><b></b><span></span></div><div class="cap"></div>`;
      canvas = el.firstElementChild;
      now = new Map(); at = null;
      canvas.addEventListener('mousemove', (e) => { const h = hit(e); canvas.style.cursor = h === 'hub' || h?.row?.kind === 'dir' ? 'pointer' : ''; if (h?.row) on.select(h.row); });
      canvas.addEventListener('mousedown', (e) => e.preventDefault()); // the search box keeps the focus
      canvas.addEventListener('click', (e) => {
        const h = hit(e);
        if (h === 'hub') on.up();
        else if (h?.row?.kind === 'dir') on.open(h.row.path);
      });
    }
    const drives = page.path === '';
    move(rings(items, page.total), page.path);
    el.querySelector('.cap').textContent = page.free ? tr('{0} free on this drive', size(page.free)) : drives ? '' : ' ';
  }

  // ---------- weather ----------
  // drawn here, in colour: every system's emoji looks different
  const SUN = (x, y, r) => `<g class="turns" style="transform-origin:${x}px ${y}px" stroke="#f5b83d" stroke-width="1.7" stroke-linecap="round"><circle cx="${x}" cy="${y}" r="${r}" fill="#f5b83d" stroke="none"/>${[0, 45, 90, 135, 180, 225, 270, 315].map((d) => `<path d="M${x} ${y - r - 2.2}v-1.6" transform="rotate(${d} ${x} ${y})"/>`).join('')}</g>`;
  const CLOUD = (y = 0, c = '#b8c4d2') => `<path class="drifts" d="M7 ${18 + y}a4 4 0 0 1-.4-8 5.6 5.6 0 0 1 10.7-1.1A4.6 4.6 0 0 1 17 ${18 + y}z" fill="${c}"/>`;
  const DROPS = (c, d) => `<path class="falls" d="${d}" stroke="${c}" stroke-width="1.7" stroke-linecap="round" fill="none"/>`;
  const SKY = {
    sun: SUN(12, 12, 4.6),
    moon: '<path d="M19.5 14.6A8 8 0 0 1 9.4 4.5a8 8 0 1 0 10.1 10.1z" fill="#c9d3f0"/>',
    partly: SUN(16, 8, 3.2) + CLOUD(1),
    cloud: CLOUD(0),
    fog: CLOUD(-3) + DROPS('#9aa7b6', 'M5 18h14M7.5 21h9'),
    rain: CLOUD(-3) + DROPS('#4c9cff', 'M8.5 18l-1 2.6M12.5 18l-1 2.6M16.5 18l-1 2.6'),
    snow: CLOUD(-3) + DROPS('#a8d4ff', 'M8 18.4v.01M12 18.4v.01M16 18.4v.01M10 21.2v.01M14 21.2v.01'),
    storm: CLOUD(-3, '#8d9aac') + '<path d="M13 14l-4 5h3l-1 4 4.5-5.5h-3l1.5-3.5z" fill="#f5b83d"/>',
  };
  const sky = (k) => `<svg class="sky" viewBox="0 0 24 24">${SKY[k] || SKY.cloud}</svg>`;

  let curve = null, first = null, drawn = '';
  const esc = (s) => String(s ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));

  function weather(items) {
    const n = items[0].data.now;
    first = items[0];
    const facts = [[tr('Feels like'), `${n.feels}°`], [tr('Humidity'), `${n.humidity}%`], [tr('Wind'), `${n.wind} ${n.speed}`]];
    const html = `<div class="top">${sky(n.icon)}<b>${n.temp}°</b><div class="where"><div>${esc(n.place)}</div><span>${esc(n.sky)}</span></div><dl>${facts.map(([k, v]) => `<dt>${esc(k)}</dt><dd>${esc(v)}</dd>`).join('')}</dl></div><div class="hours"></div>`;
    if (drawn !== html) { el.innerHTML = drawn = html; curve = null; }
    day(first);
  }

  /** The 24 hours of the selected day: temperature as a line, rain as bars below it. */
  function day(it) {
    const hold = el.querySelector('.hours'), h = it?.data?.hours;
    if (!hold || !h?.length || hold._of === it.path) return;
    hold._of = it.path;
    const W = 640, H = 96, top = 24, low = 66, all = h.map((x) => x[1]), lo = Math.min(...all), hi = Math.max(...all);
    const to = h.map(([, t]) => (hi === lo ? (top + low) / 2 : low - ((t - lo) / (hi - lo)) * (low - top)));
    const from = curve && curve.length === to.length ? curve : to.map(() => low);
    const x = (i) => 14 + (i * (W - 28)) / (h.length - 1);
    const step = 3, clock = (n) => new Date(2000, 0, 1, n).toLocaleTimeString(document.documentElement.lang, { hour: 'numeric' });
    const labels = h.map(([hour, t], i) => (i % step ? '' : `<text x="${x(i)}" y="${H - 3}" class="hr">${i === 0 && it === first ? esc(tr('Now')) : esc(clock(hour))}</text><text class="tp" data-i="${i}" x="${x(i)}">${t}°</text>`)).join('');
    const rain = h.map(([, , r], i) => (r < 10 ? '' : `<rect x="${x(i) - 5}" width="10" y="${82 - r * 0.2}" height="${r * 0.2}" rx="2"/>`)).join('');
    hold.innerHTML = `<svg viewBox="0 0 ${W} ${H}" aria-hidden="true"><defs><linearGradient id="fade" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="var(--accent)" stop-opacity=".3"/><stop offset="1" stop-color="var(--accent)" stop-opacity="0"/></linearGradient></defs><g class="rain">${rain}</g><path class="under" fill="url(#fade)"/><path class="line"/>${labels}</svg>`;
    const line = hold.querySelector('.line'), under = hold.querySelector('.under'), tps = [...hold.querySelectorAll('.tp')];
    const start = performance.now(), time = SeekMotion.still() ? 0 : 320;
    const draw = () => {
      if (hold._of !== it.path) return;
      const t = time ? Math.min(1, (performance.now() - start) / time) : 1, e = 1 - Math.pow(1 - t, 3);
      const y = curve = to.map((v, i) => lerp(from[i], v, e));
      let d = `M${x(0)} ${y[0]}`;
      for (let i = 1; i < y.length; i++) { const m = (x(i - 1) + x(i)) / 2; d += `C${m} ${y[i - 1]} ${m} ${y[i]} ${x(i)} ${y[i]}`; }
      line.setAttribute('d', d); under.setAttribute('d', `${d}L${x(y.length - 1)} 80L${x(0)} 80Z`);
      tps.forEach((p) => p.setAttribute('y', y[+p.dataset.i] - 8));
      if (t < 1) requestAnimationFrame(draw);
    };
    draw();
  }

  /** `e` springs into place from `from`. */
  function pop(e, from, spring = 'pop') {
    if (SeekMotion.still()) return;
    const s = getComputedStyle(document.documentElement);
    e.animate([{ transform: from }, { transform: 'none' }], { duration: parseFloat(s.getPropertyValue(`--${spring}-t`)), easing: s.getPropertyValue(`--${spring}`) });
  }

  // ---------- a card on top of the list: emoji, images, the clipboard, timers ----------
  const CARDS = ['emoji', 'img', 'clip', 'timer', 'newtimer'];
  const RING = 2 * Math.PI * 32;
  const clock = (s) => { const h = Math.floor(s / 3600), two = (n) => String(n).padStart(2, '0'); return h ? `${h}:${two(Math.floor(s / 60) % 60)}:${two(s % 60)}` : `${Math.floor(s / 60)}:${two(s % 60)}`; };
  let carded = '';

  function card(it) {
    const k = it.kind, d = it.data || {}, timer = k.endsWith('timer');
    if (!el.firstElementChild) { el.innerHTML = '<div class="art"></div><div class="what"><b></b><span></span></div>'; carded = ''; }
    const [art, what] = el.children, [b, s] = what.children;
    const key = `${k}\0${timer ? `${d.end}|${d.label}` : it.path}`, moved = carded && carded !== key;
    if (carded !== key) {
      carded = key;
      const color = k === 'clip' && /^(#([0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})|(rgb|hsl)a?\([\d\s.,%/deg]+\))$/i.test(d.text || '') ? d.text : '';
      art.className = `art ${k}`; art.hidden = k === 'clip' && !color;
      art.innerHTML = k === 'emoji' ? `<span>${esc(it.path)}</span>` : k === 'img' ? on.picture(it) : color ? `<i style="background:${esc(color)}"></i>`
        : timer ? `<svg viewBox="0 0 76 76"><circle cx="38" cy="38" r="32"/><circle class="left" cx="38" cy="38" r="32" stroke-dasharray="${RING}"/></svg>` : '';
      b.hidden = k === 'clip' && !color;
      if (!timer) {
        b.textContent = k === 'clip' ? color : it.title;
        if (k === 'img') s.innerHTML = on.snippet(it.sub); else s.textContent = k === 'clip' ? (color ? it.sub : d.text) : it.sub;
      }
      if (moved) {
        pop(art, k === 'emoji' ? 'scale(.6) rotate(-12deg)' : 'scale(.9)', k === 'emoji' ? 'bounce' : 'pop');
        if (!SeekMotion.still()) what.animate([{ opacity: 0, transform: 'translateY(6px)' }, {}], { duration: 160, easing: 'ease-out' });
      }
    }
    if (timer) {
      const left = k === 'timer' ? Math.max(0, d.end - Math.floor(Date.now() / 1000)) : d.secs, ring = art.querySelector('.left');
      // it runs on to where it will be in a second, so it never stands still
      ring.style.strokeDashoffset = RING * (1 - Math.min(1, k === 'timer' ? Math.max(0, left - 1) / (d.secs || Math.max(left, 1)) : 1));
      art.classList.toggle('soon', k === 'timer' && left <= 10);
      b.textContent = clock(left); s.textContent = d.label || tr('Timer');
    }
  }

  // ---------- convert: the file on the left becomes the one on the right ----------
  const TINT = { pdf: '#e5484d', word: '#3b7ddd', excel: '#2f9e62', ppt: '#e0683c', image: '#9b6bdf', sound: '#db5a9a', video: '#1f9fb5', web: '#d98a1f', text: '#7d8794' };
  const LOOK = [[/^pdf$/, 'pdf'], [/^(docx?|docm|rtf|odt)$/, 'word'], [/^(xlsx?|xlsm|ods|csv|tsv)$/, 'excel'], [/^(ppt[xm]?|ppsx|odp)$/, 'ppt'], [/^(jpe?g|jfif|png|webp|gif|bmp|tiff?|ico|heic|heif|avif)$/, 'image'],
    [/^(mp3|wav|flac|m4a|ogg|opus|aac|wma)$/, 'sound'], [/^(mp4|m4v|mov|mkv|avi|webm|wmv)$/, 'video'], [/^(html?|json)$/, 'web']];
  const tint = (ext) => TINT[LOOK.find(([re]) => re.test(ext))?.[1] || 'text'];
  const PAGE = '<svg class="sheet" viewBox="0 0 60 74"><path class="edge" d="M8 1.5h31L58.5 21v45a6.5 6.5 0 0 1-6.5 6.5H8A6.5 6.5 0 0 1 1.5 66V8A6.5 6.5 0 0 1 8 1.5z"/><path class="fold" d="M39 1.5V15a6 6 0 0 0 6 6h13.5"/></svg>';
  let shownTo = null, shownState = '', shownPath = '';

  function convert(c) {
    if (!el.firstElementChild) {
      el.innerHTML = `<div class="stage"><div class="file from">${PAGE}<span class="ext"></span></div><div class="track">${'<i></i>'.repeat(5)}</div><div class="file to">${PAGE}<div class="fill">${PAGE}</div><span class="ext"></span><svg class="tick" viewBox="0 0 24 24"><circle cx="12" cy="12" r="11"/><path d="m7 12.4 3.4 3.4L17 9"/></svg></div></div><div class="what"><b></b><span></span></div>`;
      shownTo = null; shownState = ''; shownPath = '';
    }
    const [from, to] = el.querySelectorAll('.file'), still = SeekMotion.still();
    if (shownPath !== c.path) {
      from.querySelector('.ext').textContent = c.from.toUpperCase();
      from.style.setProperty('--tint', tint(c.from));
      if (shownPath) pop(from, 'translateY(10px) scale(.9)');
      shownPath = c.path;
    }
    if (shownTo !== c.to) {
      // the old letters leave upwards, the new ones come from below
      const old = to.querySelector('.ext:not(.gone)'), now = old.cloneNode();
      now.textContent = c.to.toUpperCase() || '?';
      old.after(now); old.classList.add('gone');
      if (shownTo === null || still) old.remove();
      else {
        old.animate([{}, { transform: 'translateY(-14px)', opacity: 0 }], { duration: 130, easing: 'ease-in' }).finished.catch(() => {}).then(() => old.remove());
        pop(now, 'translateY(16px)');
        now.animate([{ opacity: 0 }, {}], 160);
        pop(to, 'scale(.93) rotate(-2deg)');
      }
      to.style.setProperty('--tint', c.to ? tint(c.to) : 'var(--ghost)');
      shownTo = c.to;
    }
    const before = shownState;
    shownState = c.state;
    box.classList.toggle('running', c.state === 'run');
    box.classList.toggle('made', c.state === 'done');
    box.classList.toggle('failed', c.state === 'fail');
    el.classList.toggle('guess', c.state === 'run' && !c.progress);
    el.style.setProperty('--part', c.state === 'done' ? 1 : c.state === 'run' && c.progress ? c.progress / 1000 : 0);
    if (c.state === 'done' && before === 'run') pop(to, 'scale(.8)', 'bounce');
    const [b, s] = el.querySelector('.what').children;
    const bare = c.name.replace(/\.[^.]*$/, '');
    b.textContent = c.state === 'done' ? c.more : c.name;
    const time = c.secs > 2 ? ` · ${clock(c.secs)}` : '';
    s.textContent = c.state === 'run' ? (c.progress ? tr('Converting… {0}%', Math.round(c.progress / 10)) : tr('Converting…')) + time : c.state === 'done' ? tr('Ready') : c.state === 'fail' ? c.more : c.to ? `${size(c.size)} → ${bare}.${c.to}` : size(c.size);
  }

  /** For the current results: 'storage', 'weather', 'convert', 'card' or '' and what's drawn for it. */
  function show(items, handlers) {
    on = handlers;
    const kind = items[items.length - 1]?.data?.page ? 'storage' : items[0]?.data?.now ? 'weather' : items.some((i) => i.data?.convert) ? 'convert' : items[0]?.kind === 'ask' ? 'ask'
      : CARDS.includes(items[0]?.kind) && items.every((i) => CARDS.includes(i.kind) || i.kind === 'info') ? 'card' : '';
    const wait = items[0]?.data?.wait;
    if (!wait) box.classList.remove('waits'); else box.classList.add('waits');
    if (kind !== el.dataset.kind) {
      el.dataset.kind = kind; el.hidden = !kind; el.innerHTML = ''; canvas = null; drawn = ''; curve = null; page = null;
      cancelAnimationFrame(frame);
      box.classList.toggle('storage', kind === 'storage'); box.classList.toggle('weather', kind === 'weather');
      box.classList.toggle('convert', kind === 'convert'); box.classList.toggle('card', kind === 'card'); box.classList.toggle('ask', kind === 'ask'); box.classList.remove('running', 'made', 'failed');
    }
    if (kind === 'storage') storage(items);
    if (kind === 'weather') weather(items);
    if (kind === 'convert' && !el.firstElementChild) convert(items.find((i) => i.data?.convert).data.convert);
    if (kind === 'ask') { const html = on.pills(items[0].data.desk); if (drawn !== html) el.innerHTML = drawn = html; }
    if (kind === 'card' && !el.firstElementChild) card(items[0]);
    return kind;
  }

  /** The selection moved to `it`. */
  function select(it) {
    if (el.dataset.kind === 'storage') { picked = it?.data?.bytes !== undefined ? it.path : ''; hub(it); paint(); }
    if (el.dataset.kind === 'weather') day(it?.kind === 'day' ? it : first);
    if (el.dataset.kind === 'convert' && it?.data?.convert) convert(it.data.convert);
    if (el.dataset.kind === 'card' && CARDS.includes(it?.kind)) card(it);
  }

  /** What stands on the right of a row, and its dot. */
  const dot = (it) => { const c = colours.get(it.path); return `<i class="dot" style="background:${it.path && c !== undefined && goal.has(it.path) ? (light() ? LIGHT : DARK)[c] : 'var(--ghost)'}"></i>`; };
  function range(it, items) {
    const days = items.filter((i) => i.kind === 'day'), lo = Math.min(...days.map((d) => d.data.lo)), hi = Math.max(...days.map((d) => d.data.hi));
    const at = (t) => ((t - lo) / Math.max(1, hi - lo)) * 100;
    return `<span class="lo">${it.data.lo}°</span><span class="range"><i style="left:${at(it.data.lo)}%;right:${100 - at(it.data.hi)}%"></i></span><span class="hi">${it.data.hi}°</span>`;
  }

  return { show, select, size, sky, dot, range, page: () => page };
})();
