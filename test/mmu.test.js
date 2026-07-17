import { test } from 'node:test';
import assert from 'node:assert/strict';
import { MMU } from '../src/mmu.js';

test('KUSEG, KSEG0 and KSEG1 are three views of the same RAM byte', () => {
  const m = new MMU();
  m.store32(0x00000000, 0x11223344);          // KUSEG
  assert.equal(m.load32(0x80000000) >>> 0, 0x11223344); // KSEG0
  assert.equal(m.load32(0xa0000000) >>> 0, 0x11223344); // KSEG1
  m.store32(0xa0000010, 0xdeadbeef);          // write via KSEG1
  assert.equal(m.load32(0x00000010) >>> 0, 0xdeadbeef); // read via KUSEG
});

test('memory is little-endian', () => {
  const m = new MMU();
  m.store32(0x100, 0xaabbccdd);
  assert.equal(m.load8(0x100), 0xdd); // lowest address holds the low byte
  assert.equal(m.load8(0x101), 0xcc);
  assert.equal(m.load8(0x102), 0xbb);
  assert.equal(m.load8(0x103), 0xaa);
  assert.equal(m.load16(0x100), 0xccdd);
});

test('2 MB RAM mirrors across the low 8 MB window', () => {
  const m = new MMU();
  m.store32(0x00000000, 0x12345678);
  // 0x00200000 is one 2 MB span up - same physical byte
  assert.equal(m.load32(0x00200000) >>> 0, 0x12345678);
});

test('the scratchpad is its own 1 KB region', () => {
  const m = new MMU();
  m.store32(0x1f800000, 0xcafebabe);
  assert.equal(m.load32(0x1f800000) >>> 0, 0xcafebabe);
  assert.equal(m.load32(0x00000000) >>> 0, 0); // distinct from RAM
});

test('BIOS is readable and read-only', () => {
  const m = new MMU();
  const rom = new Uint8Array(512 * 1024);
  rom[0] = 0x78; rom[1] = 0x56; rom[2] = 0x34; rom[3] = 0x12;
  m.loadBios(rom);
  assert.equal(m.load32(0xbfc00000) >>> 0, 0x12345678); // reset vector, KSEG1
  m.store32(0xbfc00000, 0xffffffff);                    // ignored
  assert.equal(m.load32(0xbfc00000) >>> 0, 0x12345678);
});

test('I_STAT / I_MASK round-trip through the interrupt controller', () => {
  const m = new MMU();
  m.intc = { stat: 0, mask: 0, writeStat(v) { this.stat &= v; }, writeMask(v) { this.mask = v & 0x7ff; } };
  m.intc.stat = 0x5;
  m.store32(0x1f801074, 0x1); // I_MASK
  assert.equal(m.load32(0x1f801074) & 0x7ff, 0x1);
  assert.equal(m.load32(0x1f801070) & 0x7ff, 0x5);
});
