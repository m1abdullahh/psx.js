// gate.js - run a whole ps1-tests category and summarize pass/fail.
//
// Usage: node tools/gate.js <category>       e.g. gpu, gte, dma, cpu, timers
//
// For GPU/MDEC tests (which ship a `vram.png` reference) we render, then compare
// our VRAM against the reference in 15-bit space (normalizing the 5->8 bit color
// expansion). For the rest we run the program and read its TTY verdict.

import { readFileSync, existsSync, readdirSync, statSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { runSteps } from './screenshot.js';
import { runExe, verdict } from './run-exe.js';
import { decodePNG } from './png.js';

const ROOT = new URL('../roms/ps1-tests/', import.meta.url).pathname;

function findExes(dir) {
  const out = [];
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) out.push(...findExes(p));
    else if (name.toLowerCase().endsWith('.exe')) out.push(p);
  }
  return out;
}

export function compareVram(gpu, refPath) {
  const ref = decodePNG(readFileSync(refPath));
  const v = gpu.vram;
  const total = 1024 * 512;
  let match = 0;
  for (let i = 0; i < total; i++) {
    const mine = v[i] & 0x7fff;
    const r = ref.data[i * 4] >> 3, g = ref.data[i * 4 + 1] >> 3, b = ref.data[i * 4 + 2] >> 3;
    if (mine === ((b << 10) | (g << 5) | r)) match++;
  }
  return match / total;
}

function gateOne(exe, { steps = 6_000_000, imageThreshold = 0.90 } = {}) {
  const ref = join(dirname(exe), 'vram.png');
  const name = exe.slice(ROOT.length);
  if (existsSync(ref)) {
    const psx = runSteps(new Uint8Array(readFileSync(exe)), steps);
    const pct = compareVram(psx.gpu, ref);
    return { name, kind: 'image', pct, ok: pct >= imageThreshold };
  }
  const { tty } = runExe(new Uint8Array(readFileSync(exe)), { maxSteps: steps });
  const v = verdict(tty);
  const fails = (tty.match(/\bfail\b/gi) || []).length;
  const passes = (tty.match(/\bpass\b/gi) || []).length;
  return { name, kind: 'tty', ok: v === 'OK' || (passes > 0 && fails === 0), passes, fails, verdict: v };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const cat = process.argv[2];
  if (!cat) { console.error('usage: node tools/gate.js <category>'); process.exit(2); }
  const dir = join(ROOT, cat);
  const exes = findExes(dir).sort();
  let ok = 0;
  for (const exe of exes) {
    let r;
    try { r = gateOne(exe); } catch (e) { r = { name: exe.slice(ROOT.length), ok: false, err: e.message }; }
    if (r.ok) ok++;
    const detail = r.kind === 'image' ? `${(r.pct * 100).toFixed(1)}% pixels`
      : r.err ? `error: ${r.err}` : `${r.passes ?? '?'} pass / ${r.fails ?? '?'} fail`;
    console.log(`${r.ok ? 'OK  ' : 'FAIL'}  ${r.name.padEnd(40)} ${detail}`);
  }
  console.log(`\n${cat}: ${ok}/${exes.length} ok`);
}
