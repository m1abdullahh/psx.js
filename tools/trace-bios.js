// trace-bios.js — boot a real BIOS and report how far it gets.
//
//   node tools/trace-bios.js roms/bios/SCPH1001.BIN [steps]
//
// This is the diagnostic that drove the BIOS bring-up. It boots the ROM, prints
// the kernel's TTY banner, reports whether the A0/B0/C0 call vectors got
// installed, and dumps the final CPU/exception state so you can see where it
// stalls.
//
// Current status (SCPH1001): the real kernel boots far enough to print
//   "PS-X Realtime Kernel Ver.2.5 ... KERNEL SETUP!"
// and install its call dispatchers, then falls into an exception loop. The
// proximate cause is a CPU-accuracy divergence: the kernel's first B-function
// call (B(0x18) SetDefaultExitFromException) happens before the dispatchers are
// installed. Fixing it needs a reference-trace bisection against a known-good
// emulator. See docs/90-verify.md.

import { readFileSync } from 'node:fs';
import { PSX } from '../src/psx.js';

const path = process.argv[2] || 'roms/bios/SCPH1001.BIN';
const steps = process.argv[3] ? parseInt(process.argv[3], 10) : 80_000_000;

const psx = new PSX();
psx.loadBios(new Uint8Array(readFileSync(path)));
let tty = '';
psx.bios.onChar = (c) => { tty += c; };

for (let i = 0; i < steps; i++) psx.step();

const disp = (a) => psx.mmu.load32(a) !== 0 ? 'installed' : 'empty';
const excName = { 4: 'ADEL', 5: 'ADES', 8: 'SYSCALL', 10: 'RI', 0: 'INT' };
const code = (psx.cpu.cop0.cause >>> 2) & 0x1f;
let vram = 0;
for (let k = 0; k < 1024 * 512; k++) if (psx.gpu.vram[k] !== 0) vram++;

console.log('=== BIOS boot report ===');
console.log('kernel TTY:\n' + (tty || '(none)'));
console.log('\nA0 vector:', disp(0xa0), '| B0:', disp(0xb0), '| C0:', disp(0xc0));
console.log('final PC = 0x' + (psx.cpu.pc >>> 0).toString(16));
console.log('last exception: ' + (excName[code] || code) + '  EPC=0x' + (psx.cpu.cop0.epc >>> 0).toString(16));
console.log('VRAM non-blank pixels =', vram);
