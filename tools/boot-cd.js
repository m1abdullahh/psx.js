// boot-cd.js - boot a BIOS with a disc inserted, and screenshot the result.
//
//   node tools/boot-cd.js <bios.bin> <disc.bin> [steps] [out.png]
//
// The disc image is read on demand from the file (they're ~600 MB), so we don't
// load the whole thing into memory. Prints how far the boot got and saves a PNG.

import { readFileSync, writeFileSync, openSync, readSync } from 'node:fs';
import { PSX } from '../src/psx.js';
import { Disc } from '../src/disc.js';
import { encodePNG } from './png.js';
import { vramRGBA, asciiVram } from './screenshot.js';

const [biosPath, discPath, stepsArg, outPath] = process.argv.slice(2);
if (!biosPath || !discPath) { console.error('usage: node tools/boot-cd.js <bios.bin> <disc.bin> [steps] [out.png]'); process.exit(2); }
const steps = stepsArg ? parseInt(stepsArg, 10) : 300_000_000;
const out = outPath || 'cd.png';

// file-backed sector reader (2352-byte sectors)
const fd = openSync(discPath, 'r');
const sectorBuf = Buffer.alloc(2352);
const disc = new Disc((lba) => { readSync(fd, sectorBuf, 0, 2352, lba * 2352); return new Uint8Array(sectorBuf); },
  Math.floor(readFileSync(discPath).length / 2352));

const psx = new PSX();
psx.loadBios(new Uint8Array(readFileSync(biosPath)));
psx.loadDisc(disc);

let cdCmds = 0;
const origCmd = psx.cdrom.command.bind(psx.cdrom);
psx.cdrom.command = (c) => { cdCmds++; return origCmd(c); };

for (let i = 0; i < steps; i++) psx.step();

let nb = 0; for (let k = 0; k < 1024 * 512; k++) if (psx.gpu.vram[k] !== 0) nb++;
console.log('final PC = 0x' + (psx.cpu.pc >>> 0).toString(16));
console.log('CD-ROM commands issued by the BIOS:', cdCmds);
console.log('VRAM non-blank pixels =', nb);
writeFileSync(out, encodePNG(vramRGBA(psx.gpu), 1024, 512));
console.log('wrote ' + out);
console.log(asciiVram(psx.gpu, { x: psx.gpu.dispX, y: psx.gpu.dispY, w: psx.gpu.dispW || 320, h: psx.gpu.dispH || 240, cols: 80, rows: 26 }));
