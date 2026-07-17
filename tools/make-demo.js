// make-demo.js - hand-assemble a tiny PS1 homebrew and write it as a PS-EXE.
//
// "Move the square": a real MIPS program that runs on the emulator's CPU. Each
// frame it reads the digital pad over SIO, nudges a square by the D-pad, clears
// the screen and draws the square through the GPU. It exercises the full
// interactive path - CPU + controller + GPU - as an actual program, not a
// JS-driven demo.
//
//   node tools/make-demo.js            # writes roms/paddemo.exe
//
// A two-pass assembler resolves labels; every branch/jump is followed by an
// explicit nop for its delay slot.

import { writeFileSync } from 'node:fs';

// instruction encoders (register numbers used directly)
const R = (funct, rd, rs, rt, sh = 0) => (((rs & 31) << 21) | ((rt & 31) << 16) | ((rd & 31) << 11) | ((sh & 31) << 6) | (funct & 0x3f)) >>> 0;
const I = (op, rt, rs, imm) => (((op & 0x3f) << 26) | ((rs & 31) << 21) | ((rt & 31) << 16) | (imm & 0xffff)) >>> 0;
const J = (op, addr) => (((op & 0x3f) << 26) | ((addr >>> 2) & 0x3ffffff)) >>> 0;

// register aliases
const zero = 0, v0 = 2, t0 = 8, t1 = 9, t2 = 10, t3 = 11, s0 = 16, s1 = 17, ra = 31;

// each program entry is either a label (string) or a fn(labels, pc) -> word
const K = (w) => () => w >>> 0;                                  // constant word
const addiu = (rt, rs, imm) => K(I(0x09, rt, rs, imm));
const ori = (rt, rs, imm) => K(I(0x0d, rt, rs, imm));
const lui = (rt, imm) => K(I(0x0f, rt, 0, imm));
const sw = (rt, rs, imm) => K(I(0x2b, rt, rs, imm));
const sh = (rt, rs, imm) => K(I(0x29, rt, rs, imm));
const sb = (rt, rs, imm) => K(I(0x28, rt, rs, imm));
const lb = (rt, rs, imm) => K(I(0x20, rt, rs, imm));
const lw = (rt, rs, imm) => K(I(0x23, rt, rs, imm));
const andi = (rt, rs, imm) => K(I(0x0c, rt, rs, imm));
const slti = (rt, rs, imm) => K(I(0x0a, rt, rs, imm));
const slt = (rd, rs, rt) => K(R(0x2a, rd, rs, rt));
const sll = (rd, rt, sh) => K(R(0x00, rd, 0, rt, sh));
const or = (rd, rs, rt) => K(R(0x25, rd, rs, rt));
const jr = (rs) => K(R(0x08, 0, rs, 0));
const jalr = (rd, rs) => K(R(0x09, rd, rs, 0));
const nop = () => K(0);
// label-relative
const bne = (rs, rt, label) => (L, pc) => I(0x05, rt, rs, (L[label] - (pc + 4)) >> 2);
const beq = (rs, rt, label) => (L, pc) => I(0x04, rt, rs, (L[label] - (pc + 4)) >> 2);
const j = (label) => (L) => J(0x02, L[label]);
const jal = (label) => (L) => J(0x03, L[label]);

const GP0 = 0x1f801810;
const JOY = 0x1f801040;

// li reg, imm32  (as two instructions)
const li = (rt, imm) => [lui(rt, (imm >>> 16) & 0xffff), ori(rt, rt, imm & 0xffff)];

const prog = [
  // --- entry: init position + GPU draw area/offset ---
  addiu(s0, zero, 150),                 // x
  addiu(s1, zero, 100),                 // y
  ...li(t0, GP0),
  K(I(0x0f, t1, 0, 0xe300)), ori(t1, t1, 0x0000), sw(t1, t0, 0),   // E3 draw area TL = 0
  lui(t1, 0xe403), ori(t1, t1, 0xbd3f), sw(t1, t0, 0),             // E4 draw area BR = (319,239)
  lui(t1, 0xe500), ori(t1, t1, 0x0000), sw(t1, t0, 0),             // E5 draw offset = 0

  'loop',
  jal('vsync'), nop(),                  // pace to ~60 Hz
  jal('readPad'), nop(),                // v0 = buttons (active low)

  andi(t1, v0, 0x10), bne(t1, zero, 'noUp'), nop(), addiu(s1, s1, -2),   // Up
  'noUp',
  andi(t1, v0, 0x40), bne(t1, zero, 'noDown'), nop(), addiu(s1, s1, 2),  // Down
  'noDown',
  andi(t1, v0, 0x80), bne(t1, zero, 'noLeft'), nop(), addiu(s0, s0, -2), // Left
  'noLeft',
  andi(t1, v0, 0x20), bne(t1, zero, 'noRight'), nop(), addiu(s0, s0, 2), // Right
  'noRight',
  // keep the square on screen: clamp x to [8,296], y to [8,216]
  slti(t1, s0, 8), beq(t1, zero, 'xLo'), nop(), addiu(s0, zero, 8), 'xLo',
  addiu(t1, zero, 296), slt(t1, t1, s0), beq(t1, zero, 'xHi'), nop(), addiu(s0, zero, 296), 'xHi',
  slti(t1, s1, 8), beq(t1, zero, 'yLo'), nop(), addiu(s1, zero, 8), 'yLo',
  addiu(t1, zero, 216), slt(t1, t1, s1), beq(t1, zero, 'yHi'), nop(), addiu(s1, zero, 216), 'yHi',

  // clear screen: fill rectangle (dark blue)
  ...li(t0, GP0),
  lui(t1, 0x0230), ori(t1, t1, 0x1810), sw(t1, t0, 0),   // fill cmd + colour
  sw(zero, t0, 0),                                       // xy = 0
  lui(t1, 0x00f0), ori(t1, t1, 0x0140), sw(t1, t0, 0),   // wh = 320x240

  // draw the square: monochrome rectangle (green), respects draw area/offset
  lui(t1, 0x6000), ori(t1, t1, 0xff40), sw(t1, t0, 0),   // cmd 0x60 + colour
  sll(t2, s1, 16), andi(t3, s0, 0xffff), or(t2, t2, t3), sw(t2, t0, 0), // xy = x|(y<<16)
  lui(t1, 0x0010), ori(t1, t1, 0x0010), sw(t1, t0, 0),   // wh = 16x16

  j('loop'), nop(),

  // --- readPad: 5-byte digital-pad handshake, returns buttons in v0 ---
  'readPad',
  ...li(t0, JOY),
  addiu(t1, zero, 0x03), sh(t1, t0, 0x0a),               // JOY_CTRL: select
  addiu(t1, zero, 0x01), sb(t1, t0, 0), lb(zero, t0, 0), // TX 0x01 -> id
  addiu(t1, zero, 0x42), sb(t1, t0, 0), lb(zero, t0, 0), // TX 0x42 -> 0x41
  sb(zero, t0, 0), lb(zero, t0, 0),                      // TX 0x00 -> 0x5A
  sb(zero, t0, 0), lb(t2, t0, 0),                        // TX 0x00 -> buttons lo
  sb(zero, t0, 0), lb(t3, t0, 0),                        // TX 0x00 -> buttons hi
  sh(zero, t0, 0x0a),                                    // JOY_CTRL: deselect
  andi(t2, t2, 0xff), sll(t3, t3, 8), or(v0, t2, t3),    // v0 = lo | (hi<<8)
  jr(ra), nop(),

  // --- vsync: spin until the VBLANK bit sets in I_STAT, then acknowledge it ---
  'vsync',
  ...li(t0, 0x1f801070),
  'waitVb',
  lw(t1, t0, 0), nop(),                                  // read I_STAT (load delay)
  andi(t1, t1, 0x1), beq(t1, zero, 'waitVb'), nop(),     // loop until VBLANK
  addiu(t2, zero, -2), sw(t2, t0, 0),                    // clear the VBLANK bit
  jr(ra), nop(),
].flat();

// two-pass assemble at 0x80010000
const BASE = 0x80010000;
function assemble(items) {
  const labels = {};
  let pc = BASE;
  const insns = [];
  for (const it of items) {
    if (typeof it === 'string') labels[it] = pc;
    else { insns.push({ pc, gen: it }); pc += 4; }
  }
  return insns.map((x) => x.gen(labels, x.pc) >>> 0);
}

// Assemble the program into a ready-to-sideload PS-EXE (exported for tests).
export function buildDemo() {
  const words = assemble(prog);
  const payload = new Uint8Array(words.length * 4);
  const pv = new DataView(payload.buffer);
  words.forEach((w, i) => pv.setUint32(i * 4, w, true));

  const exe = new Uint8Array(0x800 + payload.length);
  for (let i = 0; i < 8; i++) exe[i] = 'PS-X EXE'.charCodeAt(i);
  const h = new DataView(exe.buffer);
  h.setUint32(0x10, BASE, true);              // pc0
  h.setUint32(0x18, BASE, true);              // t_addr
  h.setUint32(0x1c, payload.length, true);    // t_size
  exe.set(payload, 0x800);
  return { exe, count: words.length };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const { exe, count } = buildDemo();
  const out = new URL('../roms/paddemo.exe', import.meta.url).pathname;
  writeFileSync(out, exe);
  console.log(`wrote ${out} (${count} instructions)`);
}
