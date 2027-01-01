// node tests/back.js: the steps Esc goes back through in ui/app.js, without a browser
const assert = require('assert');
const src = require('fs').readFileSync(require('path').join(__dirname, '../ui/app.js'), 'utf8');
const part = src.slice(src.indexOf('let trail = [];'), src.indexOf('async function run()'));
const t = new Function(`let camefrom = '', items = [], sel = 0;
  const input = { value: '', focus() {}, setSelectionRange() {} }, run = () => {};
  ${part}
  return { go(q, row) { items = [{ path: row }]; go(q); }, back() { stepBack(); return [input.value, camefrom]; }, type(q) { input.value = q; prune(); } };`)();

t.type('/storage ');
t.go('/storage C:\\', 'C:\\');
t.go('/storage C:\\Users\\', 'C:\\Users');
assert.deepEqual(t.back(), ['/storage C:\\', 'C:\\Users'], 'one folder, on the row it came from');
assert.deepEqual(t.back(), ['/storage ', 'C:\\']);
assert.deepEqual(t.back(), ['', ''], 'no step left: cleared');

t.type('/convert rep');
t.go('/convert C:\\report.pdf ', 'C:\\report.pdf');
t.type('/convert C:\\report.pdf to w');
t.go('/convert C:\\report.pdf ', 'docx|C:\\report.pdf'); // converting stays on the same file
assert.deepEqual(t.back(), ['/convert rep', 'C:\\report.pdf'], 'the file is one step');

t.go('/convert C:\\report.pdf ', 'C:\\report.pdf');
t.type('spotify');
assert.deepEqual(t.back(), ['', ''], 'something else typed: the old steps are gone');
console.log('back ok');
