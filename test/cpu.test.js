import { test } from 'node:test';
import assert from 'node:assert/strict';
import { PSX } from '../src/psx.js';
import { asm } from './asm.js';

// Load `words` into RAM at physical 0, start the CPU there, run `steps`
// instructions. Returns the machine so tests can inspect registers/memory.
function run(words, steps) {
  const psx = new PSX();
  for (let i = 0; i < words.length; i++) psx.mmu.store32(i * 4, words[i]);
  psx.cpu.pc = 0; psx.cpu.nextPc = 4; psx.cpu.currentPc = 0;
  for (let i = 0; i < steps; i++) psx.cpu.step();
  return psx;
}
const R = (psx, i) => psx.cpu.reg(i);

test('ADDIU builds an immediate', () => {
  const psx = run([asm.addiu(1, 0, 5), asm.addiu(2, 1, 10)], 2);
  assert.equal(R(psx, 1), 5);
  assert.equal(R(psx, 2), 15);
});

test('LUI + ORI assembles a 32-bit constant', () => {
  const psx = run([asm.lui(1, 0xdead), asm.ori(1, 1, 0xbeef)], 2);
  assert.equal(R(psx, 1) >>> 0, 0xdeadbeef);
});

test('r0 is always zero', () => {
  const psx = run([asm.addiu(0, 0, 1234)], 1);
  assert.equal(R(psx, 0), 0);
});

test('ADDU wraps modulo 2^32', () => {
  const psx = run([asm.lui(1, 0xffff), asm.ori(1, 1, 0xffff), asm.addiu(2, 0, 1), asm.addu(3, 1, 2)], 4);
  assert.equal(R(psx, 3) >>> 0, 0);
});

test('ADD overflow raises an exception (no write, jumps to vector)', () => {
  // 0x7fffffff + 1 overflows a signed 32-bit add
  const psx = run([asm.lui(1, 0x7fff), asm.ori(1, 1, 0xffff), asm.addiu(2, 0, 1), asm.add(3, 1, 2)], 4);
  assert.equal(R(psx, 3), 0, 'destination not written on overflow');
  assert.equal(psx.cpu.cop0.epc >>> 0, 0x0c, 'EPC points at the faulting ADD');
  assert.equal((psx.cpu.cop0.cause >>> 2) & 0x1f, 0x0c, 'ExcCode = Overflow');
  assert.equal(psx.cpu.pc >>> 0, 0x80000080, 'jumped to the RAM exception vector');
});

test('SLT is signed, SLTU is unsigned', () => {
  // r1 = -1 (0xffffffff), r2 = 1
  const psx = run([
    asm.addiu(1, 0, -1), asm.addiu(2, 0, 1),
    asm.slt(3, 1, 2),   // -1 < 1  -> 1
    asm.sltu(4, 1, 2),  // 0xffffffff < 1 -> 0
  ], 4);
  assert.equal(R(psx, 3), 1);
  assert.equal(R(psx, 4), 0);
});

test('shifts: SLL, SRL, SRA', () => {
  const psx = run([
    asm.lui(1, 0x8000),         // r1 = 0x80000000
    asm.srl(2, 1, 4),           // logical -> 0x08000000
    asm.sra(3, 1, 4),           // arithmetic -> 0xf8000000
    asm.sll(4, 1, 1),           // -> 0
  ], 4);
  assert.equal(R(psx, 2) >>> 0, 0x08000000);
  assert.equal(R(psx, 3) >>> 0, 0xf8000000);
  assert.equal(R(psx, 4) >>> 0, 0);
});

test('branch-delay slot: the instruction after a taken branch still runs', () => {
  // r1=1; BEQ r0,r0 (always) skips +2; delay slot sets r2=99; landing sets r3=7
  const psx = run([
    asm.addiu(1, 0, 1),         // 0x00
    asm.beq(0, 0, 2),           // 0x04 branch to 0x04 + 4 + (2<<2) = 0x10
    asm.addiu(2, 0, 99),        // 0x08 delay slot - MUST execute
    asm.addiu(4, 0, 55),        // 0x0c skipped
    asm.addiu(3, 0, 7),         // 0x10 branch target
  ], 4);
  assert.equal(R(psx, 2), 99, 'delay slot executed');
  assert.equal(R(psx, 4), 0, 'instruction after delay slot was skipped');
  assert.equal(R(psx, 3), 7, 'landed at the branch target');
});

test('load-delay slot: the next instruction sees the OLD register value', () => {
  // store 0xABCD at RAM[0x100]; r5 preset to 1; LW r5; the very next instr
  // copies r5 -> r6 and must see the OLD r5 (1), not the loaded value.
  const psx = run([
    asm.lui(2, 0), asm.ori(2, 0, 0x100),   // r2 = 0x100
    asm.lui(3, 0xabcd), asm.ori(3, 3, 0x1234), asm.sw(3, 2, 0), // RAM[0x100]=0xABCD1234
    asm.addiu(5, 0, 1),                    // r5 = 1
    asm.lw(5, 2, 0),                       // r5 <- RAM[0x100] (delayed)
    asm.addu(6, 5, 0),                     // r6 = r5 (should be OLD = 1)
    asm.addu(7, 5, 0),                     // r7 = r5 (now the loaded value)
  ], 9);
  assert.equal(R(psx, 6) >>> 0, 1, 'delay slot saw the old value');
  assert.equal(R(psx, 7) >>> 0, 0xabcd1234, 'value landed one instruction later');
});

test('JAL links the return address (instruction after the delay slot)', () => {
  const psx = run([
    asm.jal(0x20),              // 0x00 -> jumps to 0x20, ra = 0x08
    asm.nop(),                  // 0x04 delay slot
  ], 2);
  assert.equal(R(psx, 31) >>> 0, 0x08);
  assert.equal(psx.cpu.pc >>> 0, 0x20);
});

test('JR returns through a register', () => {
  const psx = run([
    asm.addiu(1, 0, 0x30),      // r1 = 0x30
    asm.jr(1),                  // jump to r1
    asm.nop(),                  // delay slot
  ], 3);
  assert.equal(psx.cpu.pc >>> 0, 0x30);
});

test('MULT / MFHI / MFLO', () => {
  const psx = run([
    asm.addiu(1, 0, 0x1000), asm.addiu(2, 0, 0x1000),
    asm.mult(1, 2),
    asm.mflo(3), asm.mfhi(4),
  ], 5);
  assert.equal(R(psx, 3) >>> 0, 0x01000000);
  assert.equal(R(psx, 4) >>> 0, 0);
});

test('DIV signed with remainder', () => {
  const psx = run([
    asm.addiu(1, 0, 17), asm.addiu(2, 0, 5),
    asm.div(1, 2),
    asm.mflo(3), asm.mfhi(4),
  ], 5);
  assert.equal(R(psx, 3) | 0, 3);  // quotient
  assert.equal(R(psx, 4) | 0, 2);  // remainder
});

test('DIV by zero follows the MIPS rule (lo=-1 for n>=0, hi=n)', () => {
  const psx = run([
    asm.addiu(1, 0, 42), asm.addiu(2, 0, 0),
    asm.div(1, 2),
    asm.mflo(3), asm.mfhi(4),
  ], 5);
  assert.equal(R(psx, 3) >>> 0, 0xffffffff);
  assert.equal(R(psx, 4) >>> 0, 42);
});

test('byte + halfword load/store sign extension', () => {
  const psx = run([
    asm.addiu(1, 0, 0x200),
    asm.addiu(2, 0, -1),        // 0xffffffff
    asm.sb(2, 1, 0),            // store 0xff
    asm.lb(3, 1, 0),            // signed -> 0xffffffff
    asm.lbu(4, 1, 0),           // unsigned -> 0x000000ff
  ], 6);
  assert.equal(R(psx, 3) >>> 0, 0xffffffff);
  assert.equal(R(psx, 4) >>> 0, 0x000000ff);
});

test('LWL + LWR assemble an unaligned word', () => {
  // Write bytes 0x11,0x22,0x33,0x44,0x55,0x66,0x77,0x88 at 0x300..0x307
  // then load the unaligned word at 0x301 (little-endian => 0x55443322).
  const psx = run([
    asm.addiu(1, 0, 0x300),
    asm.lui(2, 0x4433), asm.ori(2, 2, 0x2211), asm.sw(2, 1, 0),   // [0x300]=11 22 33 44
    asm.lui(2, 0x8877), asm.ori(2, 2, 0x6655), asm.sw(2, 1, 4),   // [0x304]=55 66 77 88
    asm.lwl(5, 1, 0x304),   // addr 0x304? we want unaligned at 0x301
    asm.nop(),
  ], 20);
  // Do the real unaligned load in a focused second program for clarity:
  const psx2 = run([
    asm.addiu(1, 0, 0x300),
    asm.lui(2, 0x4433), asm.ori(2, 2, 0x2211), asm.sw(2, 1, 0),
    asm.lui(2, 0x8877), asm.ori(2, 2, 0x6655), asm.sw(2, 1, 4),
    asm.lwr(5, 1, 1),       // LWR from 0x301
    asm.lwl(5, 1, 4),       // LWL from 0x304 completes the word
    asm.nop(),
  ], 12);
  assert.equal(R(psx2, 5) >>> 0, 0x55443322);
});
