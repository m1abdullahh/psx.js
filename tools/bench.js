// bench.js - measure emulation speed on the real workload.
//
//   node tools/bench.js [steps]
//
// Boots BIOS+disc (if present in roms/) or the pad demo, runs `steps`
// instructions via the chunked scheduler, and reports steps/second.
// Real-time is ~33.9M steps/second (one instruction per clock, a simplification).

import { readFileSync, openSync, readSync, existsSync } from 'node:fs';
import { PSX } from '../src/psx.js';
import { Disc } from '../src/disc.js';
import { loadExe } from '../src/exe.js';

const steps = parseInt(process.argv[2] || '300000000', 10);
const psx = new PSX();

const bios = 'roms/bios/SCPH1001.BIN', disc = 'roms/Tekken3.bin';
if (existsSync(bios) && existsSync(disc)) {
  const fd = openSync(disc, 'r');
  const buf = Buffer.alloc(2352);
  psx.loadBios(new Uint8Array(readFileSync(bios)));
  psx.loadDisc(new Disc((lba) => { readSync(fd, buf, 0, 2352, lba * 2352); return new Uint8Array(buf); }, 268934));
  console.log('workload: BIOS + Tekken 3 boot');
} else {
  loadExe(psx, new Uint8Array(readFileSync('roms/paddemo.exe')));
  console.log('workload: paddemo.exe');
}

const t0 = process.hrtime.bigint();
psx.run(steps);
const dt = Number(process.hrtime.bigint() - t0) / 1e9;
const rate = steps / dt;
console.log(`${steps.toLocaleString()} steps in ${dt.toFixed(1)}s = ${(rate / 1e6).toFixed(1)}M steps/s (${(100 * rate / 33_868_800).toFixed(0)}% of real-time)`);
