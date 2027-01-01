// The page of one chat or GitHub issue, in place of the results: what was said, the steps an agent takes, and how it's going.
window.SeekTalk = (() => {
  const el = document.getElementById('talk'), box = document.getElementById('box');
  const esc = (s) => String(s ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
  const KEEP = 3; // steps in a row that stay visible
  const MARK = {
    open: '<circle cx="12" cy="12" r="8.5"/><circle cx="12" cy="12" r="1.6" fill="currentColor"/>',
    closed: '<circle cx="12" cy="12" r="8.5"/><path d="m8.4 12.3 2.5 2.5 4.8-5.2"/>',
    pull: '<circle cx="6.5" cy="6" r="2.5"/><circle cx="6.5" cy="18" r="2.5"/><circle cx="17.5" cy="18" r="2.5"/><path d="M6.5 8.5v7M17.5 15.5V9a3 3 0 0 0-3-3H11m2.5-2.5L11 6l2.5 2.5"/>',
    merged: '<circle cx="6.5" cy="6" r="2.5"/><circle cx="6.5" cy="18" r="2.5"/><circle cx="17.5" cy="12" r="2.5"/><path d="M6.5 8.5v7M6.5 8.5c.5 2.500 3.500 3.500 8.500 3.500"/>',
  };
  let page = null, opened = new Set(), shown = [], clock = 0, give = '';

  /** The round sign of an issue or a pull request, in GitHub's colours. */
  const mark = (d) => `<svg class="mark ${esc(d.state)}${d.pr ? ' pr' : ''}" viewBox="0 0 24 24">${MARK[d.state === 'merged' ? 'merged' : d.pr ? 'pull' : d.state] || MARK.open}</svg>`;
  const labels = (all, max = 9) => (all || []).slice(0, max).map((l) => `<i class="label" style="--c:#${esc(l.color)}">${esc(l.name)}</i>`).join('');
  const time = (s) => { const two = (n) => String(n).padStart(2, '0'), h = Math.floor(s / 3600); return h ? `${h}:${two(Math.floor(s / 60) % 60)}:${two(s % 60)}` : `${Math.floor(s / 60)}:${two(s % 60)}`; };

  /** Entries as blocks: steps in a row are one. */
  function blocks(p) {
    const out = [];
    p.entries.forEach((e, i) => {
      const last = out[out.length - 1];
      if (e.k === 'step') { if (last?.k === 'steps') last.all.push(e.text); else out.push({ k: 'steps', id: `s${out.length}`, all: [e.text] }); }
      else out.push({ ...e, id: `${e.k}${out.length}` });
    });
    if (p.state === 'work') {
      const last = out[out.length - 1];
      if (last?.k === 'steps') last.live = true;
      else out.push({ k: 'steps', id: `s${out.length}`, all: [tr('Thinking…')], live: true });
    }
    return out.map((b) => {
      if (b.k === 'steps') {
        const all = opened.has(b.id) || b.all.length === KEEP + 1 ? b.all : b.all.slice(-KEEP), more = b.all.length - all.length;
        return { cls: 'steps', html: `${more ? `<button data-open="${b.id}">${esc(tr('{0} earlier steps', more))}</button>` : ''}${all.map((s, i) => `<div class="step${b.live && i === all.length - 1 ? ' now' : ''}"><i></i><span>${esc(s)}</span></div>`).join('')}` };
      }
      if (b.k === 'you') {
        const long = b.text.length > 420 && !opened.has(b.id);
        return { cls: 'you', html: `<div>${esc(long ? b.text.slice(0, 400) : b.text)}${long ? `… <button data-open="${b.id}">${esc(tr('Show all'))}</button>` : ''}</div>` };
      }
      if (b.k === 'bad') return { cls: 'bad', html: esc(b.text) };
      return { cls: b.k === 'said' ? 'said md' : 'md ai', text: b.text, html: (b.who ? `<div class="by"><b>${esc(b.who)}</b> ${esc(b.when)}</div>` : '') + b.html + (b.k === 'ai' ? `<button class="copy" data-copy="1" tabindex="-1">${esc(tr('Copy'))}</button>` : '') };
    });
  }

  const STATE = { work: 'Working', done: 'Done', fail: "Couldn't finish", stop: 'Stopped', open: 'Open now', idle: '' };
  const ISSUE = { open: 'Opened', /* "Open" is the verb in other languages */ closed: 'Closed', merged: 'Merged', draft: 'Draft' };
  function head() {
    const p = page, s = p.issue ? tr(ISSUE[p.state] || '') : tr(STATE[p.state] || '');
    const t = !p.issue && p.state === 'work' && p.since ? ` ${time(Math.max(0, Math.floor(Date.now() / 1000) - p.since))}` : '';
    const chip = el.querySelector('.state');
    chip.hidden = !s; chip.className = `state ${p.state}${p.pr ? ' pr' : ''}`; el.querySelector('.halt').hidden = !(p.mine && p.state === 'work'); chip.textContent = s + t;
  }

  /** Draws `p`; what's already there stays, so nothing flickers while an agent writes. */
  function show(p, icon, pills = give) {
    const first = !page || page.path !== p.path;
    if (first) {
      opened = new Set(); shown = [];
      el.innerHTML = '<div class="top"><div class="ic"></div><div class="tx"><div class="t"></div><div class="s"></div></div><span class="state" hidden></span><button class="halt" data-stop="1" tabindex="-1" hidden></button></div><div class="log"></div><div class="give" hidden></div>';
      el.querySelector('.halt').textContent = tr('Stop');
    }
    give = pills;
    const g = el.querySelector('.give');
    if (g._v !== pills) { g._v = pills; g.innerHTML = pills; g.hidden = !pills; }
    page = p; el.hidden = false; box.classList.add('talk');
    const log = el.querySelector('.log'), low = log.scrollHeight - log.scrollTop - log.clientHeight < 40;
    el.querySelector('.ic').innerHTML = p.issue ? mark(p) : icon;
    el.querySelector('.t').textContent = p.title;
    el.querySelector('.s').innerHTML = esc(p.sub) + (p.labels?.length ? ` ${labels(p.labels)}` : '') + (p.run ? ` <button class="run${p.run.live ? ' live' : ''}" data-run="${esc(p.run.path)}">${esc(tr(p.run.live ? '{0} is on it' : 'What {0} did', p.run.who))}</button>` : '');
    head();
    const now = blocks(p);
    now.forEach((b, i) => {
      if (shown[i]?.html === b.html && shown[i].cls === b.cls) return;
      const d = document.createElement('div');
      d.className = `entry ${b.cls}`; d.innerHTML = b.html; d._text = b.text;
      d.querySelectorAll('pre').forEach((pre) => { const c = document.createElement('button'); c.className = 'copy'; c.dataset.copy = 'code'; c.tabIndex = -1; c.textContent = tr('Copy'); const w = document.createElement('div'); w.className = 'code'; pre.replaceWith(w); w.append(pre, c); });
      const old = log.children[i];
      if (old) old.replaceWith(d); else { log.append(d); if (!first && !SeekMotion.still()) d.animate([{ opacity: 0, transform: 'translateY(8px)' }, {}], { duration: 200, easing: 'cubic-bezier(.16,1,.3,1)' }); }
    });
    while (log.children.length > now.length) log.lastElementChild.remove();
    shown = now;
    // a chat is read from its end, an issue from its start
    if (!p.issue && (first || low)) log.scrollTop = log.scrollHeight;
    clearInterval(clock);
    if (!p.issue && p.state === 'work') clock = setInterval(head, 1000);
  }

  function close() {
    clearInterval(clock);
    page = null; shown = []; el.hidden = true; el.innerHTML = '';
    box.classList.remove('talk');
  }
  const scroll = (by) => el.querySelector('.log')?.scrollBy({ top: by, behavior: SeekMotion.still() ? 'auto' : 'smooth' });

  const textOf = (b) => (b.dataset.copy === 'code' ? b.parentElement.querySelector('pre').textContent.replace(/\n$/, '') : b.closest('.entry')._text || '');
  return { textOf, show, close, scroll, mark, labels, open: (id) => { opened.add(id); shown = []; show(page, el.querySelector('.ic').innerHTML); }, page: () => page, el };
})();
