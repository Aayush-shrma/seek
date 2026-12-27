// The pages' side of src/lang.rs: the English text is the key, what a translation misses stays English.
window.SeekLang = (() => {
  let dict = {};
  const tr = (s, ...args) => (Object.hasOwn(dict, s) ? dict[s] : String(s)).replace(/\{(\d)\}/g, (m, n) => args[n] ?? m);

  function set(l) { dict = l.dict || {}; document.documentElement.lang = l.code; }

  /** Translate what's written in the HTML. A sentence with <b> in it is one text. */
  function dom(el) {
    for (const a of ['placeholder', 'aria-label', 'title']) if (el.hasAttribute(a)) el.setAttribute(a, tr(el.getAttribute(a)));
    if (el.children.length && Object.hasOwn(dict, el.innerHTML.trim())) { el.innerHTML = tr(el.innerHTML.trim()); return; }
    for (const n of el.childNodes) {
      if (n.nodeType === 3) { const s = n.data.trim(); if (s) n.data = n.data.replace(s, () => tr(s)); }
      else if (n.nodeType === 1 && !/^(script|style|svg)$/i.test(n.tagName)) dom(n);
    }
  }
  return { tr, set, dom };
})();
const { tr } = window.SeekLang;
