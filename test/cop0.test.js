import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Cop0, EXC } from '../src/cop0.js';
import { PSX } from '../src/psx.js';

test('exception pushes the interrupt-enable/mode stack; RFE pops it', () => {
  const c = new Cop0();
  c.sr = 0x0000000f; // IEc=1 KUc=1 IEp=1 KUp=1
  const vec = c.enterException(EXC.SYSCALL, 0x1000, false);
  assert.equal(vec >>> 0, 0x80000080, 'RAM exception vector (BEV=0)');
  assert.equal(c.sr & 0x3f, 0x3c, 'low bits shifted up by two (interrupts now disabled)');
  assert.equal(c.epc >>> 0, 0x1000, 'EPC = faulting PC');
  assert.equal((c.cause >>> 2) & 0x1f, EXC.SYSCALL, 'ExcCode recorded');
  c.returnFromException();
  assert.equal(c.sr & 0xf, 0x0f, 'RFE restored the previous enable/mode');
});

test('exception in a delay slot sets BD and EPC = pc - 4', () => {
  const c = new Cop0();
  c.enterException(EXC.OVERFLOW, 0x2004, true);
  assert.equal(c.epc >>> 0, 0x2000);
  assert.equal((c.cause >>> 31) & 1, 1, 'BD bit set');
});

test('BEV=1 routes to the ROM vector', () => {
  const c = new Cop0();
  c.sr = 1 << 22; // BEV
  const vec = c.enterException(EXC.INT, 0x100, false);
  assert.equal(vec >>> 0, 0xbfc00180);
});

test('interrupt fires only with IEc set and a matching IM bit', () => {
  const c = new Cop0();
  c.setHardwareIrq(true);           // external line -> CAUSE bit 10 (IP2)
  c.sr = 0;                         // interrupts off
  assert.equal(c.interruptPending(), false);
  c.sr = 1;                         // IEc on, but IM2 (SR bit 10) off
  assert.equal(c.interruptPending(), false);
  c.sr = 1 | (1 << 10);            // IEc on + IM2 on
  assert.equal(c.interruptPending(), true);
  c.setHardwareIrq(false);
  assert.equal(c.interruptPending(), false);
});

test('SYSCALL instruction traps to the exception vector', () => {
  const psx = new PSX();
  psx.mmu.store32(0, 0x0000000c); // SYSCALL
  psx.cpu.pc = 0; psx.cpu.nextPc = 4;
  psx.cpu.step();
  assert.equal((psx.cpu.cop0.cause >>> 2) & 0x1f, EXC.SYSCALL);
  assert.equal(psx.cpu.pc >>> 0, 0x80000080);
  assert.equal(psx.cpu.cop0.epc >>> 0, 0);
});
