// node tests/lang.js: every language file fits the texts in the code. Spanish must be complete, others may miss some.
const fs = require('fs'), path = require('path'), assert = require('assert');
const root = path.join(__dirname, '..');
const read = (f) => fs.readFileSync(path.join(root, f), 'utf8').replace(/\r\n/g, '\n');
const rust = fs.readdirSync(path.join(root, 'src')).filter((f) => f.endsWith('.rs')).map((f) => read('src/' + f).split('#[cfg(test)]\nmod tests')[0]).join('\n');
const page = read('ui/settings.html'), bar = read('ui/app.js') + read('ui/panel.js') + read('ui/talk.js');
const code = [rust.replace(/\\"/g, '"'), page, bar, read('ui/index.html'), read('ui/themes.js'), read('ui/panel.js')].join('\n').replace(/\\'/g, "'").replace(/&amp;/g, '&');

// what is certainly shown: arguments of t(), f(), tr() and set_status(), and the text in Settings' HTML
const used = new Set();
const all = (s, re) => [...s.matchAll(re)].forEach((m) => used.add(m[1].replace(/\\(["'])/g, '$1')));
all(rust, /\b(?:t|f|set_status)\(\s*"((?:[^"\\]|\\.)+)"/g);
for (const s of [page, bar]) { all(s, /\btr\('((?:[^'\\]|\\.)+)'/g); all(s, /\btr\("((?:[^"\\]|\\.)+)"/g); all(s, /\btoast\('((?:[^'\\]|\\.)+)'/g); all(s, /\badd\('\w+', (?:win \? )?'((?:[^'\\]|\\.)+)'/g); }
const html = page.slice(page.indexOf('<nav>'), page.indexOf('<div id="toast"')).replace(/<div class="preview">[\s\S]*?<\/div><\/div>\n/, '');
all(html, /<(?:h1|h2|p|div|button)(?: [^>]*)?>([^<\s][^<]*(?:<b>[^<]*<\/b>[^<]*)*)<\/(?:h1|h2|p|div|button)>/g);
all(html, /(?:aria-label|placeholder)="([^"]+)"/g);
const names = /^(Seek|Windows|github\.com.*|setup .*)$/; // the same in every language

for (const file of fs.readdirSync(path.join(root, 'ui/lang'))) {
  const dict = JSON.parse(read('ui/lang/' + file));
  assert(rust.includes(`include_str!("../ui/lang/${file}")`), `${file} is missing from LANGS in src/lang.rs`);
  const holes = (s) => (s.match(/\{\d\}|\{query\}|<\/?\w+>/g) || []).sort().join();
  const bad = [];
  for (const [en, to] of Object.entries(dict)) {
    if (!code.includes(en)) bad.push(`not in the code any more: ${en}`);
    if (holes(en) !== holes(to)) bad.push(`{0} or <b> differ: ${en}`);
    if (to !== en && (dict[to] ?? to) !== to) bad.push(`would be translated twice: ${en}`);
  }
  const missing = [...used].filter((s) => !names.test(s) && !Object.hasOwn(dict, s.replace(/&amp;/g, '&')));
  if (file === 'es.json') bad.push(...missing.map((s) => `not translated: ${s}`));
  assert(!bad.length, `${file}\n  ${bad.join('\n  ')}`);
  console.log(`${file} ok, ${Object.keys(dict).length} texts, ${missing.length} still in English`);
}
