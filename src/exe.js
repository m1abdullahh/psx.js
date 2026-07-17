// exe.js — the PS-EXE sideloader.
//
// A PS-EXE is the PS1's "load this into RAM and jump to it" format — the same
// idea as dropping a .ch8 straight into CHIP-8 memory, just with a header. The
// real BIOS parses this header off a disc; we do it directly, which lets us run
// homebrew and the JaCzekanski test programs with NO BIOS and NO CD-ROM. This
// is the single biggest verification unlock in the whole project.
//
// Header layout (first 0x800 bytes of the file):
//   0x000  "PS-X EXE"      magic
//   0x010  pc0             initial program counter (entry point)
//   0x014  gp0             initial global pointer ($gp / r28)
//   0x018  t_addr          where in RAM to copy the payload
//   0x01C  t_size          payload size
//   0x030  s_addr          initial stack base ($sp / r29)
//   0x034  s_size          stack size (sp = s_addr + s_size)
// The payload itself starts at file offset 0x800 and is `t_size` bytes.

import { RAM_SIZE } from './mmu.js';

export function parseExeHeader(bytes) {
  let magic = '';
  for (let i = 0; i < 8; i++) magic += String.fromCharCode(bytes[i]);
  if (magic !== 'PS-X EXE') throw new Error(`not a PS-EXE (magic="${magic}")`);
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return {
    pc0: dv.getUint32(0x10, true) >>> 0,
    gp0: dv.getUint32(0x14, true) >>> 0,
    tAddr: dv.getUint32(0x18, true) >>> 0,
    tSize: dv.getUint32(0x1c, true) >>> 0,
    sAddr: dv.getUint32(0x30, true) >>> 0,
    sSize: dv.getUint32(0x34, true) >>> 0,
  };
}

// Copy the payload into RAM and set the CPU up to start executing it.
// `defaultSp` is used when the EXE leaves the stack pointer unset (the test
// ROMs ship with s_addr = 0 and rely on the loader to pick one).
export function loadExe(psx, bytes, { defaultSp = 0x801ffff0 } = {}) {
  const h = parseExeHeader(bytes);
  const payload = bytes.subarray(0x800, 0x800 + h.tSize);

  const phys = psx.mmu.mask(h.tAddr) & (RAM_SIZE - 1);
  psx.mmu.ram.set(payload, phys);

  const cpu = psx.cpu;
  cpu.pc = h.pc0;
  cpu.nextPc = (h.pc0 + 4) >>> 0;
  cpu.currentPc = h.pc0;

  cpu.setReg(28, h.gp0); // $gp
  const sp = h.sAddr !== 0 ? (h.sAddr + h.sSize) >>> 0 : defaultSp;
  cpu.setReg(29, sp);    // $sp
  cpu.setReg(30, sp);    // $fp

  return h;
}
