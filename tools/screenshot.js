// screenshot.js — run a PS-EXE for a while, then dump the GPU's VRAM.
//
// Usage: node tools/screenshot.js <file.exe> [steps] [out.png]
//
// Writes a 1024x512 PNG of the whole VRAM and prints an ASCII thumbnail of the
// top-left display area. Also exported for tests / the gate runner.

import { readFileSync, writeFileSync } from 'node:fs';
import { PSX } from '../src/psx.js';
import { loadExe } from '../src/exe.js';
import { encodePNG } from './png.js';

// Run a fixed number of CPU steps (drawing happens well before a program's
// final idle loop, so we don't need to detect completion).
export function runSteps(bytes, steps = 8_000_000) {
  const psx = new PSX();
  loadExe(psx, bytes);
  for (let i = 0; i < steps; i++) psx.step();
  return psx;
}

// Whole VRAM as RGBA (1024x512), 5-bit channels expanded to 8-bit by <<3.
export function vramRGBA(gpu) {
  const out = new Uint8ClampedArray(1024 * 512 * 4);
  for (let i = 0; i < 1024 * 512; i++) {
    const px = gpu.vram[i];
    out[i * 4] = (px & 0x1f) << 3;
    out[i * 4 + 1] = ((px >> 5) & 0x1f) << 3;
    out[i * 4 + 2] = ((px >> 10) & 0x1f) << 3;
    out[i * 4 + 3] = 255;
  }
  return out;
}

export function asciiVram(gpu, { x = 0, y = 0, w = 320, h = 240, cols = 80, rows = 30 } = {}) {
  const SH = ' .:-=+*#%@';
  let s = '';
  for (let ry = 0; ry < rows; ry++) {
    let l = '';
    for (let rx = 0; rx < cols; rx++) {
      const sx = x + ((rx * w / cols) | 0), sy = y + ((ry * h / rows) | 0);
      const px = gpu.vram[(sy & 511) * 1024 + (sx & 1023)];
      const lum = ((px & 0x1f) + ((px >> 5) & 0x1f) + ((px >> 10) & 0x1f)) / 93;
      l += SH[Math.min(9, (lum * 9) | 0)];
    }
    s += l + '\n';
  }
  return s;
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const path = process.argv[2];
  const steps = process.argv[3] ? parseInt(process.argv[3], 10) : 8_000_000;
  const out = process.argv[4] || 'vram.png';
  if (!path) { console.error('usage: node tools/screenshot.js <file.exe> [steps] [out.png]'); process.exit(2); }
  const psx = runSteps(new Uint8Array(readFileSync(path)), steps);
  writeFileSync(out, encodePNG(vramRGBA(psx.gpu), 1024, 512));
  console.error(`wrote ${out}`);
  console.error(asciiVram(psx.gpu));
}
