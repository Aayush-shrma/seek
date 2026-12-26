// node tests/motion.js: the springs in ui/motion.js, without a browser
const assert = require('assert');
let t = 0;
global.window = {};
global.matchMedia = () => ({ matches: false });
global.document = { documentElement: { classList: { contains: () => false }, style: { setProperty() {} } } };
Object.defineProperty(global, 'performance', { value: { now: () => t } });
require('../ui/motion.js');
const { Value, sample, SPRINGS } = window.SeekMotion;

for (const s of Object.values(SPRINGS)) {
  assert(Math.abs(sample(s, 100, 0, 3)[0]) < 0.01, 'arrives');
  const h = 1e-4, slope = (sample(s, 3, -4, 0.1 + h)[0] - sample(s, 3, -4, 0.1 - h)[0]) / (2 * h);
  assert(Math.abs(slope - sample(s, 3, -4, 0.1)[1]) < 0.05, 'speed is the slope of the position');
}
const v = new Value(0);
v.go(100, 'panel');
t = 60;
const before = v.now();
v.go(20, 'retreat');
const after = v.now();
assert(before[1] > 0 && Math.abs(before[0] - after[0]) < 1e-6 && Math.abs(before[1] - after[1]) < 1e-6, 'a new target never jumps');
t = 9999;
assert.deepEqual(v.now(), [20, 0]);
console.log('springs ok');
