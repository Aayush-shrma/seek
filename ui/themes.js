// Themes for the bar and the Settings window. A theme sets a few base colours; the rest is derived.
window.SeekThemes = (() => {
  const T = {
    dark:     { name: 'Dark',     bg: '#202020', text: '#f3f3f3', dim: '#a0a0a0', accent: '#4c9cff' },
    light:    { name: 'Light',    bg: '#f3f3f3', text: '#1b1b1b', dim: '#5f5f5f', accent: '#0067c0', light: true },
    midnight: { name: 'Midnight', bg: '#0f1117', text: '#e8eaf2', dim: '#8a90a6', accent: '#7c8cff' },
    graphite: { name: 'Graphite', bg: '#2a2a2e', text: '#ececf0', dim: '#a4a4ad', accent: '#b0b0ba' },
    ocean:    { name: 'Ocean',    bg: '#0e1f2b', text: '#e3f1f8', dim: '#86a7b8', accent: '#36c5d6' },
    forest:   { name: 'Forest',   bg: '#15211a', text: '#e5f0e8', dim: '#8fae99', accent: '#5fcf86' },
    grape:    { name: 'Grape',    bg: '#1b1626', text: '#efe9fb', dim: '#a597c2', accent: '#a879ff' },
    rose:     { name: 'Rose',     bg: '#241519', text: '#fae9ed', dim: '#c296a2', accent: '#ff6f91' },
    sunset:   { name: 'Sunset',   bg: '#24180f', text: '#fbeee2', dim: '#c4a48a', accent: '#ff9a3d' },
    paper:    { name: 'Paper',    bg: '#f6f1e7', text: '#2b2620', dim: '#776c5e', accent: '#b5651d', light: true },
    sky:      { name: 'Sky',      bg: '#eef5fd', text: '#14212e', dim: '#55697d', accent: '#1a73e8', light: true },
  };
  // corner radius of: the bar, its rows (= bar - the 6px around them), buttons, cards, small things
  const SHAPES = { round: [26, 20, 12, 18, 8], soft: [16, 11, 9, 13, 6], small: [7, 4, 4, 6, 3], square: [0, 0, 0, 0, 0] };

  const rgba = (hex, a) => { const n = parseInt(hex.slice(1), 16); return `rgba(${n >> 16},${(n >> 8) & 255},${n & 255},${a})`; };
  const mix = (a, b, t) => { // #rrggbb blend
    const p = (h) => [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16));
    const [x, y] = [p(a), p(b)];
    return '#' + x.map((v, i) => Math.round(v + (y[i] - v) * t).toString(16).padStart(2, '0')).join('');
  };

  /** The theme a look resolves to ("system" follows Windows' light/dark). */
  function resolve(look) {
    let id = look.theme;
    if (id === 'system') id = matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
    return T[id] || T.dark;
  }

  function vars(look) {
    const t = resolve(look), ink = t.light ? '#000000' : '#ffffff';
    const accent = /^#[0-9a-f]{6}$/i.test(look.accent || '') ? look.accent : t.accent;
    const [box, row, r, card, small] = (SHAPES[look.shape] || SHAPES.round).map((n) => n + 'px');
    return {
      '--bg': t.bg, '--dim-glass': mix(t.dim, t.text, 0.4), '--card': mix(t.bg, ink, t.light ? 0.035 : 0.05), '--text': t.text, '--dim': t.dim, '--ghost': mix(t.dim, t.bg, 0.35),
      '--line': rgba(ink, t.light ? 0.08 : 0.07), '--sel': rgba(ink, t.light ? 0.06 : 0.075), '--hover': rgba(ink, t.light ? 0.035 : 0.045),
      '--kbd': rgba(ink, t.light ? 0.06 : 0.08), '--accent': accent, '--mark': rgba(accent, t.light ? 0.25 : 0.35),
      '--err': t.light ? '#c42b1c' : '#ff8a8a', '--ok': t.light ? '#107c10' : '#6ccb5f',
      '--box': box, '--row': row, '--r': r, '--card-r': card, '--r-small': small, '--pill': look.shape === 'round' ? '999px' : r,
      '--edge': mix(t.bg, ink, t.light ? 0.14 : 0.17), 'color-scheme': t.light ? 'light' : 'dark',
    };
  }

  /** Paint this page and its window frame with `look`. */
  function apply(look, invoke) {
    const t = resolve(look), v = vars(look), root = document.documentElement.style;
    for (const k in v) root.setProperty(k, v[k]);
    document.documentElement.classList.toggle('still', look.animations === false);
    if (invoke) invoke('frame_style', { bg: t.bg, light: !!t.light, system: look.theme === 'system', radius: (SHAPES[look.shape] || SHAPES.round)[0] }).catch(() => {});
  }

  /** Keep "system" in step with Windows' light/dark switch. */
  function follow(getLook, invoke) {
    matchMedia('(prefers-color-scheme: light)').addEventListener('change', () => { const l = getLook(); if (l && l.theme === 'system') apply(l, invoke); });
  }

  return { list: T, shapes: Object.keys(SHAPES), apply, follow, vars, resolve };
})();
