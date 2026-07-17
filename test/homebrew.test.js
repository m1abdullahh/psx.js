import { test } from 'node:test';
import assert from 'node:assert/strict';
import { PSX } from '../src/psx.js';
import { loadExe } from '../src/exe.js';
import { PAD } from '../src/sio.js';
import { buildDemo } from '../tools/make-demo.js';

// Run the hand-written "move the square" homebrew and drive it with the pad -
// this exercises the whole interactive path: CPU executing MIPS -> SIO reading
// the controller -> GPU drawing -> VSync pacing.
function boot() {
  const psx = new PSX();
  loadExe(psx, buildDemo().exe);
  return psx;
}
const run = (psx, n) => { for (let i = 0; i < n; i++) psx.step(); };

// leftmost green pixel = the square's position (or null if not drawn)
function square(psx) {
  const v = psx.gpu.vram;
  let x = null, y = 0;
  for (let j = 0; j < 240; j++) for (let i = 0; i < 320; i++) {
    const p = v[j * 1024 + i] & 0x7fff;
    const r = p & 0x1f, g = (p >> 5) & 0x1f, b = (p >> 10) & 0x1f;
    if (g > 0x18 && r < 0x12 && b < 8 && (x === null || i < x)) { x = i; y = j; }
  }
  return x === null ? null : { x, y };
}

test('the homebrew renders its square', () => {
  const psx = boot();
  run(psx, 3_000_000);
  const s = square(psx);
  assert.ok(s, 'square is drawn');
  assert.equal(s.x, 150); assert.equal(s.y, 100); // its starting position
});

test('the square follows the D-pad (CPU + SIO + GPU end to end)', () => {
  const psx = boot();
  run(psx, 3_000_000);
  const a = square(psx);

  psx.setButton(PAD.right, true); run(psx, 8_000_000); psx.setButton(PAD.right, false); run(psx, 1_000_000);
  const b = square(psx);
  assert.ok(b.x > a.x, `moved right: ${a.x} -> ${b.x}`);

  psx.setButton(PAD.down, true); run(psx, 8_000_000); psx.setButton(PAD.down, false); run(psx, 1_000_000);
  const c = square(psx);
  assert.ok(c.y > b.y, `moved down: ${b.y} -> ${c.y}`);

  psx.setButton(PAD.left, true); run(psx, 20_000_000); psx.setButton(PAD.left, false); run(psx, 1_000_000);
  const d = square(psx);
  assert.ok(d.x < c.x, `moved left: ${c.x} -> ${d.x}`);
});
