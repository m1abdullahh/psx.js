// cop0.js — coprocessor 0, the "system control processor".
//
// COP0 is the part of the CPU that handles exceptions and interrupts. The Game
// Boy did this with a handful of bytes (IME, and a jump to a fixed vector); the
// MIPS version is a small bank of registers. The three that matter:
//
//   SR    (reg 12) — Status Register. Bit 0 (IEc) is the master interrupt
//                    enable, like the GB's IME. Bits 8..15 are per-source
//                    interrupt masks (IM). Bit 22 (BEV) picks the exception
//                    vector. Bits 0..5 are a 3-deep stack of (enable, mode)
//                    pairs that gets pushed on an exception and popped by RFE.
//   CAUSE (reg 13) — why the last exception happened. Bits 2..6 = ExcCode.
//                    Bits 8..15 = pending interrupts (IP); bit 10 is the
//                    external hardware line from the interrupt controller.
//                    Bit 31 (BD) = the exception happened in a branch-delay slot.
//   EPC   (reg 14) — the address to return to (Exception Program Counter).
//
// Exception flow, mirroring the hardware:
//   1. push the low 6 bits of SR two positions up (disables interrupts, enters
//      kernel mode) — this is the "stack".
//   2. record ExcCode in CAUSE and the faulting PC in EPC.
//   3. jump to the exception vector.
// RFE (return from exception) pops the stack, re-enabling interrupts.

export const EXC = {
  INT: 0x00,       // external interrupt
  ADEL: 0x04,      // address error, load (or instruction fetch)
  ADES: 0x05,      // address error, store
  IBE: 0x06,       // bus error on instruction fetch (e.g. executing from I/O)
  DBE: 0x07,       // bus error on data access
  SYSCALL: 0x08,   // SYSCALL instruction
  BREAK: 0x09,     // BREAK instruction
  RI: 0x0a,        // reserved (illegal) instruction
  COP_UNUSABLE: 0x0b,
  OVERFLOW: 0x0c,  // arithmetic overflow (trapping ADD/SUB)
};

export class Cop0 {
  constructor() {
    this.sr = 0;         // reg 12
    this.cause = 0;      // reg 13
    this.epc = 0;        // reg 14
    this.badVaddr = 0;   // reg 8
    // Debug/breakpoint registers (BPC, BDA, DCIC, ...) — stored so MTC0/MFC0
    // round-trip cleanly even though we don't act on hardware breakpoints.
    this.misc = new Int32Array(16);
  }

  read(idx) {
    switch (idx) {
      case 8: return this.badVaddr >>> 0;
      case 12: return this.sr >>> 0;
      case 13: return this.cause >>> 0;
      case 14: return this.epc >>> 0;
      case 15: return 0x00000002; // PRID — R3000A processor id
      default: return this.misc[idx & 15] >>> 0;
    }
  }

  write(idx, v) {
    switch (idx) {
      case 12: this.sr = v >>> 0; break;
      case 13: // only the two software-interrupt bits of CAUSE are writable
        this.cause = (this.cause & ~0x300) | (v & 0x300);
        break;
      case 14: this.epc = v >>> 0; break;
      case 8: this.badVaddr = v >>> 0; break;
      default: this.misc[idx & 15] = v | 0; break;
    }
  }

  // Reflect the interrupt controller's line into CAUSE bit 10 (IP2).
  setHardwareIrq(active) {
    if (active) this.cause |= 1 << 10;
    else this.cause &= ~(1 << 10);
  }

  // Should the CPU take an interrupt right now?
  interruptPending() {
    const ipAndIm = (this.cause >>> 8) & (this.sr >>> 8) & 0xff;
    return ipAndIm !== 0 && (this.sr & 1) !== 0;
  }

  // Enter an exception. Returns the PC to jump to.
  enterException(code, pc, inDelaySlot) {
    // push the interrupt-enable / mode stack up by two bits
    const stack = this.sr & 0x3f;
    this.sr = (this.sr & ~0x3f) | ((stack << 2) & 0x3f);

    // record the cause; preserve the hardware IP bits already in CAUSE
    this.cause = (this.cause & ~0x7c) | ((code << 2) & 0x7c);

    if (inDelaySlot) {
      this.epc = (pc - 4) >>> 0;
      this.cause |= 1 << 31; // BD
    } else {
      this.epc = pc >>> 0;
      this.cause &= ~(1 << 31);
    }

    // BEV (bit 22) selects the ROM vector; otherwise the RAM vector.
    return (this.sr & (1 << 22)) ? 0xbfc00180 : 0x80000080;
  }

  // RFE: pop the mode stack (re-enable interrupts / leave kernel mode).
  returnFromException() {
    const stack = this.sr & 0x3f;
    this.sr = (this.sr & ~0xf) | (stack >> 2);
  }
}
