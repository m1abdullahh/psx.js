import { test } from 'node:test';
import assert from 'node:assert/strict';
import { GTE } from '../src/gte.js';
import { renderCube } from '../tools/demo3d.js';

const pack = (lo, hi) => ((lo & 0xffff) | ((hi & 0xffff) << 16)) >>> 0;
const RTPS = (0x12 << 26) | (1 << 25) | (1 << 19) | 0x01; // sf=1

function identity(gte) {
  gte.writeControl(0, pack(4096, 0)); // RT11=1, RT12=0
  gte.writeControl(1, pack(0, 0));    // RT13=0, RT21=0
  gte.writeControl(2, pack(4096, 0)); // RT22=1, RT23=0
  gte.writeControl(3, pack(0, 0));    // RT31=0, RT32=0
  gte.writeControl(4, 4096);          // RT33=1
}

test('RTPS with an identity matrix passes the coordinates through', () => {
  const gte = new GTE();
  identity(gte);
  gte.writeControl(5, 0); gte.writeControl(6, 0); gte.writeControl(7, 0); // TR = 0
  gte.writeControl(26, 1000); // H
  gte.writeData(0, pack(100, 50)); // V0.x=100 V0.y=50
  gte.writeData(1, 200);           // V0.z=200
  gte.execute(RTPS);
  assert.equal(gte.readData(9), 100, 'IR1 = x');
  assert.equal(gte.readData(10), 50, 'IR2 = y');
  assert.equal(gte.readData(11), 200, 'IR3 = z');
  assert.equal(gte.readData(19), 200, 'SZ3 = z');
});

test('16-bit data registers read back sign-extended', () => {
  const gte = new GTE();
  gte.writeData(9, 0x0000ffff);  // IR1
  assert.equal(gte.readData(9) >>> 0, 0xffffffff);
  gte.writeData(17, 0x0000ffff); // SZ1 (unsigned) -> high half cleared
  assert.equal(gte.readData(17) >>> 0, 0x0000ffff);
});

test('the odd matrix elements (RT33) read back sign-extended', () => {
  const gte = new GTE();
  gte.writeControl(4, 0x0000ffff);
  assert.equal(gte.readControl(4) >>> 0, 0xffffffff);
});

test('FLAG masks the low bits and recomputes the error bit on write', () => {
  const gte = new GTE();
  gte.writeControl(31, 0x7fff7fff);
  assert.equal(gte.readControl(31) >>> 0, 0xffff7000);
});

test('NCLIP gives a signed area (winding) from the screen-XY FIFO', () => {
  const gte = new GTE();
  gte.writeData(12, pack(0, 0));    // SXY0 = (0,0)
  gte.writeData(13, pack(10, 0));   // SXY1 = (10,0)
  gte.writeData(14, pack(0, 10));   // SXY2 = (0,10)
  gte.execute((0x12 << 26) | (1 << 25) | 0x06); // NCLIP
  assert.equal(gte.readData(24) | 0, 100); // MAC0 = 2*area for this triangle
});

test('the 3D cube demo renders geometry (real GTE + GPU pipeline)', () => {
  const psx = renderCube(0.6);
  let nonBg = 0;
  const fb = psx.gpu.vram;
  const navy = 0x0200 & 0x7fff; // fill colour written by the demo
  for (let y = 0; y < 240; y++) for (let x = 0; x < 320; x++) {
    const px = fb[y * 1024 + x] & 0x7fff;
    if (px !== psx.gpu.vram[0]) nonBg++;
  }
  assert.ok(nonBg > 3000, `cube should cover many pixels, got ${nonBg}`);
});
