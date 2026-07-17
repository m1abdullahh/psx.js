// asm.js — a tiny MIPS assembler for tests.
//
// Just enough to hand-write short programs as arrays of 32-bit words and drop
// them into RAM. Register numbers are used directly (r0..r31).

// R-type: op=0, [rs][rt][rd][shamt][funct]
const R = (funct, rd, rs, rt, sh = 0) =>
  (((rs & 31) << 21) | ((rt & 31) << 16) | ((rd & 31) << 11) | ((sh & 31) << 6) | (funct & 0x3f)) >>> 0;
// I-type: [op][rs][rt][imm16]
const I = (op, rt, rs, imm) =>
  (((op & 0x3f) << 26) | ((rs & 31) << 21) | ((rt & 31) << 16) | (imm & 0xffff)) >>> 0;
// J-type: [op][target26]
const J = (op, target) => (((op & 0x3f) << 26) | ((target >>> 2) & 0x3ffffff)) >>> 0;

export const asm = {
  // arithmetic / logic (immediate)
  addiu: (rt, rs, imm) => I(0x09, rt, rs, imm),
  addi: (rt, rs, imm) => I(0x08, rt, rs, imm),
  andi: (rt, rs, imm) => I(0x0c, rt, rs, imm),
  ori: (rt, rs, imm) => I(0x0d, rt, rs, imm),
  xori: (rt, rs, imm) => I(0x0e, rt, rs, imm),
  lui: (rt, imm) => I(0x0f, rt, 0, imm),
  slti: (rt, rs, imm) => I(0x0a, rt, rs, imm),
  sltiu: (rt, rs, imm) => I(0x0b, rt, rs, imm),

  // arithmetic / logic (register)
  add: (rd, rs, rt) => R(0x20, rd, rs, rt),
  addu: (rd, rs, rt) => R(0x21, rd, rs, rt),
  sub: (rd, rs, rt) => R(0x22, rd, rs, rt),
  subu: (rd, rs, rt) => R(0x23, rd, rs, rt),
  and: (rd, rs, rt) => R(0x24, rd, rs, rt),
  or: (rd, rs, rt) => R(0x25, rd, rs, rt),
  xor: (rd, rs, rt) => R(0x26, rd, rs, rt),
  nor: (rd, rs, rt) => R(0x27, rd, rs, rt),
  slt: (rd, rs, rt) => R(0x2a, rd, rs, rt),
  sltu: (rd, rs, rt) => R(0x2b, rd, rs, rt),

  // shifts
  sll: (rd, rt, sh) => R(0x00, rd, 0, rt, sh),
  srl: (rd, rt, sh) => R(0x02, rd, 0, rt, sh),
  sra: (rd, rt, sh) => R(0x03, rd, 0, rt, sh),
  sllv: (rd, rt, rs) => R(0x04, rd, rs, rt),
  srlv: (rd, rt, rs) => R(0x06, rd, rs, rt),
  srav: (rd, rt, rs) => R(0x07, rd, rs, rt),

  // mult / div
  mult: (rs, rt) => R(0x18, 0, rs, rt),
  multu: (rs, rt) => R(0x19, 0, rs, rt),
  div: (rs, rt) => R(0x1a, 0, rs, rt),
  divu: (rs, rt) => R(0x1b, 0, rs, rt),
  mfhi: (rd) => R(0x10, rd, 0, 0),
  mflo: (rd) => R(0x12, rd, 0, 0),
  mthi: (rs) => R(0x11, 0, rs, 0),
  mtlo: (rs) => R(0x13, 0, rs, 0),

  // memory
  lb: (rt, rs, imm) => I(0x20, rt, rs, imm),
  lbu: (rt, rs, imm) => I(0x24, rt, rs, imm),
  lh: (rt, rs, imm) => I(0x21, rt, rs, imm),
  lhu: (rt, rs, imm) => I(0x25, rt, rs, imm),
  lw: (rt, rs, imm) => I(0x23, rt, rs, imm),
  lwl: (rt, rs, imm) => I(0x22, rt, rs, imm),
  lwr: (rt, rs, imm) => I(0x26, rt, rs, imm),
  sb: (rt, rs, imm) => I(0x28, rt, rs, imm),
  sh: (rt, rs, imm) => I(0x29, rt, rs, imm),
  sw: (rt, rs, imm) => I(0x2b, rt, rs, imm),
  swl: (rt, rs, imm) => I(0x2a, rt, rs, imm),
  swr: (rt, rs, imm) => I(0x2e, rt, rs, imm),

  // branches / jumps
  beq: (rs, rt, off) => I(0x04, rt, rs, off),
  bne: (rs, rt, off) => I(0x05, rt, rs, off),
  blez: (rs, off) => I(0x06, 0, rs, off),
  bgtz: (rs, off) => I(0x07, 0, rs, off),
  bltz: (rs, off) => I(0x01, 0, rs, off),
  bgez: (rs, off) => I(0x01, 1, rs, off),
  j: (target) => J(0x02, target),
  jal: (target) => J(0x03, target),
  jr: (rs) => R(0x08, 0, rs, 0),
  jalr: (rd, rs) => R(0x09, rd, rs, 0),

  nop: () => 0,

  // coprocessor 2 (GTE)
  mfc2: (rt, rd) => ((0x12 << 26) | (0x00 << 21) | (rt << 16) | (rd << 11)) >>> 0,
  cfc2: (rt, rd) => ((0x12 << 26) | (0x02 << 21) | (rt << 16) | (rd << 11)) >>> 0,
  mtc2: (rt, rd) => ((0x12 << 26) | (0x04 << 21) | (rt << 16) | (rd << 11)) >>> 0,
  ctc2: (rt, rd) => ((0x12 << 26) | (0x06 << 21) | (rt << 16) | (rd << 11)) >>> 0,
  cop2: (cmd) => ((0x12 << 26) | (1 << 25) | (cmd & 0x1ffffff)) >>> 0,
};
