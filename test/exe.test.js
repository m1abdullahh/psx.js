import { test } from 'node:test';
import assert from 'node:assert/strict';
import { PSX } from '../src/psx.js';
import { loadExe, parseExeHeader } from '../src/exe.js';
import { asm } from './asm.js';

// Build a PS-EXE in memory: 0x800-byte header + code payload.
function makeExe(code, { pc0 = 0x80010000, tAddr = 0x80010000 } = {}) {
  const payload = new Uint8Array(code.length * 4);
  const dv = new DataView(payload.buffer);
  code.forEach((w, i) => dv.setUint32(i * 4, w >>> 0, true));

  const exe = new Uint8Array(0x800 + payload.length);
  for (let i = 0; i < 8; i++) exe[i] = 'PS-X EXE'.charCodeAt(i);
  const h = new DataView(exe.buffer);
  h.setUint32(0x10, pc0, true);   // pc0
  h.setUint32(0x18, tAddr, true); // t_addr
  h.setUint32(0x1c, payload.length, true); // t_size
  exe.set(payload, 0x800);
  return exe;
}

// print a character via the B0 std_out_putchar HLE call
function putchar(ch) {
  return [asm.addiu(9, 0, 0x3d), asm.addiu(4, 0, ch), asm.jal(0xb0), asm.nop()];
}

test('PS-EXE header parses', () => {
  const exe = makeExe([asm.nop()]);
  const h = parseExeHeader(exe);
  assert.equal(h.pc0 >>> 0, 0x80010000);
  assert.equal(h.tAddr >>> 0, 0x80010000);
});

test('a hello-TTY PS-EXE prints through the HLE BIOS', () => {
  const self = 0x80010000 + (('OK!\n'.length * 4 + 1) * 4); // address of the halt loop
  const code = [
    ...putchar(0x4f), // 'O'
    ...putchar(0x4b), // 'K'
    ...putchar(0x21), // '!'
    ...putchar(0x0a), // '\n'
  ];
  const haltAt = 0x80010000 + code.length * 4;
  code.push(asm.j(haltAt), asm.nop()); // spin forever

  const exe = makeExe(code);
  const psx = new PSX();
  loadExe(psx, exe);
  for (let i = 0; i < 200; i++) psx.cpu.step();
  assert.equal(psx.bios.tty, 'OK!\n');
});

test('loader sets the stack pointer when the EXE leaves it zero', () => {
  const exe = makeExe([asm.nop()]);
  const psx = new PSX();
  loadExe(psx, exe, { defaultSp: 0x801ffff0 });
  assert.equal(psx.cpu.reg(29) >>> 0, 0x801ffff0);
  assert.equal(psx.cpu.reg(30) >>> 0, 0x801ffff0);
});
