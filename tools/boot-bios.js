// boot-bios.js - boot a real BIOS ROM (your own dump; none is shipped).
//
//   node tools/boot-bios.js path/to/bios.bin [steps]
//
// This is the "drop your own bios.bin" hook. It installs the ROM at the reset
// vector (0xBFC00000) and runs. The HLE hook stays on but self-disables once the
// kernel installs its own call dispatchers (see PSX.loadBios), so the genuine
// kernel drives the boot. For a fuller diagnostic, use tools/trace-bios.js.
//
// Reaching the shell needs the peripherals that are still Tier-B stubs (CD-ROM
// especially) plus a CPU-accuracy fix in the early kernel path; expect it to
// print the kernel banner and then stall. This tool exists so you can see how far.

import { readFileSync } from 'node:fs';
import { PSX } from '../src/psx.js';

const path = process.argv[2];
const steps = process.argv[3] ? parseInt(process.argv[3], 10) : 40_000_000;
if (!path) { console.error('usage: node tools/boot-bios.js <bios.bin> [steps]'); process.exit(2); }

const psx = new PSX();
try { psx.loadBios(new Uint8Array(readFileSync(path))); } catch (e) { console.error('BIOS load failed:', e.message); process.exit(1); }

psx.bios.onChar = (c) => process.stdout.write(c); // kernel TTY, as it boots

for (let i = 0; i < steps; i++) psx.step();
console.error(`\n--- ran ${steps} steps; pc=0x${(psx.cpu.pc >>> 0).toString(16)} ---`);
