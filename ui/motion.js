// Springs, shared by the bar and Settings. A moving value knows its position and speed at any moment, so a new target
// starts from there instead of from a standstill. The glass behind the bar (src/glass.rs) runs the same springs in
// Windows' compositor. Values and maths after Smooth's `motion` crate (MIT, see THIRD-PARTY.md).
window.SeekMotion = (() => {
  // [angular frequency in rad/s, damping]: below 1 it swings past the target a little
  const SPRINGS = {
    panel: [20, 0.8],    // the bar growing
    retreat: [24, 1],    // shrinking never bounces: that reads as a glitch
    follow: [26, 0.8],   // the highlight, rows finding their new place
    pop: [23, 0.62],     // = in src/glass.rs
    bounce: [25, 0.42],
  };

  /** Distance to the target and speed, `t` seconds after starting `d` away from it with speed `v`. */
  function sample([w, z], d, v, t) {
    if (z >= 1) {
      const c = v + w * d, e = Math.exp(-w * t);
      return [(d + c * t) * e, (c - w * (d + c * t)) * e];
    }
    const wd = w * Math.sqrt(1 - z * z), e = Math.exp(-z * w * t), b = (v + z * w * d) / wd;
    const s = Math.sin(wd * t), c = Math.cos(wd * t), x = e * (d * c + b * s);
    return [x, -z * w * x + e * wd * (b * c - d * s)];
  }
  /** Seconds until it can't be seen moving any more. */
  const settle = ([w, z]) => 6.2 / (Math.min(z, 1) * w);

  /** As a CSS animation from start to target. */
  function timing(s, d = 1, v = 0) {
    const end = settle(s), n = 40, at = [];
    for (let i = 0; i < n; i++) at.push((1 - sample(s, d, v, (end * i) / n)[0] / d).toFixed(4));
    return { duration: end * 1000, easing: `linear(${at.join()},1)` };
  }

  const calm = matchMedia('(prefers-reduced-motion: reduce)');
  const still = () => calm.matches || document.documentElement.classList.contains('still');

  class Value {
    constructor(x = 0) { this.set(x); }
    set(x) { this.target = x; this.spring = null; }
    /** [position, speed] right now. */
    now() {
      const t = this.spring ? (performance.now() - this.start) / 1000 : 0;
      if (!this.spring || t > settle(this.spring)) return [this.target, 0];
      const [d, v] = sample(this.spring, this.d, this.v, t);
      return [this.target + d, v];
    }
    /** Head for `x`. Returns the way there, or null if it is there at once. */
    go(x, name) {
      const [from, v] = this.now(), s = SPRINGS[name];
      this.set(x);
      if (still() || Math.abs(from - x) < 0.5) return null;
      Object.assign(this, { spring: s, d: from - x, v, start: performance.now() });
      return { from, speed: v, omega: s[0], zeta: s[1], ...timing(s, from - x, v) };
    }
  }

  // for plain CSS: `transition: transform var(--pop-t) var(--pop)`
  for (const k of ['follow', 'pop', 'bounce']) {
    const { duration, easing } = timing(SPRINGS[k]);
    document.documentElement.style.setProperty(`--${k}`, easing);
    document.documentElement.style.setProperty(`--${k}-t`, `${Math.round(duration)}ms`);
  }

  /** Light spreading inside `el` from the point of a click. */
  function bloom(el, e) {
    if (still()) return;
    const r = el.getBoundingClientRect(), x = e.clientX - r.left, y = e.clientY - r.top;
    const reach = Math.hypot(Math.max(x, r.width - x), Math.max(y, r.height - y)) * 1.35;
    const clip = document.createElement('span'), spot = document.createElement('i');
    clip.className = 'bloom';
    spot.style.cssText = `left:${x - reach}px;top:${y - reach}px;width:${reach * 2}px;height:${reach * 2}px`;
    clip.append(spot); el.append(clip);
    spot.animate([{ transform: 'scale(.12)', opacity: 0.7 }, { opacity: 1, offset: 0.15 }, { opacity: 0.75, offset: 0.4 }, { transform: 'none', opacity: 0 }],
      { duration: 420, easing: 'cubic-bezier(.16,1,.3,1)' }).finished.catch(() => {}).then(() => clip.remove());
  }

  return { SPRINGS, sample, Value, still, bloom };
})();
