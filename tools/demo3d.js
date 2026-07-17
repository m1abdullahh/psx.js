// demo3d.js - a rotating 3D cube driven through the *real* GTE and GPU.
//
// This is our stand-in for the PSn00bSDK "n00bdemo" (which needs a Linux MIPS
// toolchain we can't run here). It exercises the full geometry pipeline exactly
// as a game would: build a rotation matrix, hand each face's vertices to the GTE
// to project them to the screen (RTPT), then feed the projected triangles to the
// GPU as Gouraud-shaded primitives. If the cube looks like a cube, the GTE math
// and the rasterizer agree.
//
//   node tools/demo3d.js [out.png] [angleSteps]

import { writeFileSync } from 'node:fs';
import { PSX } from '../src/psx.js';
import { encodePNG } from './png.js';
import { asciiVram, vramRGBA } from './screenshot.js';

const FIX = (x) => Math.round(x * 4096) & 0xffff;   // 1.0 -> 4096 in .12 fixed point
const pack16 = (lo, hi) => ((lo & 0xffff) | ((hi & 0xffff) << 16)) >>> 0;

// 3x3 rotation about X then Y, as .12 fixed-point, written into GTE control regs.
function setRotation(gte, ax, ay) {
  const cx = Math.cos(ax), sx = Math.sin(ax), cy = Math.cos(ay), sy = Math.sin(ay);
  // R = Ry * Rx
  const m = [
    cy, sy * sx, sy * cx,
    0, cx, -sx,
    -sy, cy * sx, cy * cx,
  ].map(FIX);
  gte.writeControl(0, pack16(m[0], m[1]));
  gte.writeControl(1, pack16(m[2], m[3]));
  gte.writeControl(2, pack16(m[4], m[5]));
  gte.writeControl(3, pack16(m[6], m[7]));
  gte.writeControl(4, m[8]);
}

function project(gte, verts) {
  // load the three vertices into V0/V1/V2, run RTPT, read back the screen XYs
  gte.writeData(0, pack16(verts[0][0], verts[0][1])); gte.writeData(1, verts[0][2] & 0xffff);
  gte.writeData(2, pack16(verts[1][0], verts[1][1])); gte.writeData(3, verts[1][2] & 0xffff);
  gte.writeData(4, pack16(verts[2][0], verts[2][1])); gte.writeData(5, verts[2][2] & 0xffff);
  gte.execute((0x12 << 26) | (1 << 25) | (1 << 19) | 0x30); // RTPT, sf=1
  const unpack = (w) => [(w << 16) >> 16, w >> 16];
  return [unpack(gte.readData(12)), unpack(gte.readData(13)), unpack(gte.readData(14))];
}

function gp0Tri(gpu, p, colors) {
  const xy = (q) => pack16(q[0], q[1]);
  gpu.writeGP0((0x30 << 24) | colors[0]); // gouraud triangle, first color
  gpu.writeGP0(xy(p[0]));
  gpu.writeGP0(colors[1]); gpu.writeGP0(xy(p[1]));
  gpu.writeGP0(colors[2]); gpu.writeGP0(xy(p[2]));
}

export function renderCube(angle = 0.6) {
  const psx = new PSX();
  const { gte, gpu } = psx;

  // --- GPU setup: draw area = whole 320x240 display, offset 0, clear to navy
  gpu.writeGP0((0xe3 << 24) | (0 | (0 << 10)));       // draw area top-left
  gpu.writeGP0((0xe4 << 24) | (319 | (239 << 10)));   // draw area bottom-right
  gpu.writeGP0((0xe5 << 24) | 0);                     // draw offset (0,0)
  gpu.writeGP0(0x02000010);                           // fill: dark blue
  gpu.writeGP0(pack16(0, 0)); gpu.writeGP0(pack16(320, 240));

  // --- GTE setup: projection distance H, screen-center offsets, translation
  setRotation(gte, angle * 0.7, angle);
  gte.writeControl(24, 160 << 16); // OFX = screen center X
  gte.writeControl(25, 120 << 16); // OFY = screen center Y
  gte.writeControl(26, 300);       // H (projection plane distance)
  gte.writeControl(5, 0); gte.writeControl(6, 0); gte.writeControl(7, 400); // TR: push cube +Z

  // a cube, half-size 90
  const s = 90;
  const V = [
    [-s, -s, -s], [s, -s, -s], [s, s, -s], [-s, s, -s],
    [-s, -s, s], [s, -s, s], [s, s, s], [-s, s, s],
  ];
  // 6 faces (two triangles each), one flat colour per face
  const faces = [
    [[0, 1, 2, 3], 0x0000ff], [[5, 4, 7, 6], 0x00ff00],
    [[4, 0, 3, 7], 0xff0000], [[1, 5, 6, 2], 0xffff00],
    [[4, 5, 1, 0], 0xff00ff], [[3, 2, 6, 7], 0x00ffff],
  ];
  for (const [idx, color] of faces) {
    const cols = [color, color, color];
    gp0Tri(gpu, project(gte, [V[idx[0]], V[idx[1]], V[idx[2]]]), cols);
    gp0Tri(gpu, project(gte, [V[idx[0]], V[idx[2]], V[idx[3]]]), cols);
  }
  return psx;
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const out = process.argv[2] || 'cube.png';
  const angle = process.argv[3] ? parseFloat(process.argv[3]) : 0.6;
  const psx = renderCube(angle);
  writeFileSync(out, encodePNG(vramRGBA(psx.gpu), 1024, 512));
  console.error(`wrote ${out}`);
  console.error(asciiVram(psx.gpu, { x: 0, y: 0, w: 320, h: 240, cols: 72, rows: 30 }));
}
