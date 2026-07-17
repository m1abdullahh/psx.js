// interrupts.js — the interrupt controller (INTC).
//
// Just like the Game Boy had IF (requested) and IE (enabled), the PS1 has two
// registers:
//
//   I_STAT (0x1F801070) — a bit is set when a device raises its interrupt.
//   I_MASK (0x1F801074) — a bit is set to allow that interrupt through.
//
// If any bit is set in BOTH, the controller pulls the CPU's external interrupt
// line high. The CPU only *acts* on it if its own COP0 says interrupts are
// enabled (see cop0.js). So there are two gates on the GB and three here:
// device -> I_STAT & I_MASK -> COP0.
//
// A device requests an interrupt by OR-ing its bit into I_STAT. Software
// ACKNOWLEDGES by *writing 0 to that bit* — writes to I_STAT can only clear
// bits, never set them (the classic PS1 gotcha).

export const IRQ = {
  VBLANK: 0,
  GPU: 1,
  CDROM: 2,
  DMA: 3,
  TIMER0: 4,
  TIMER1: 5,
  TIMER2: 6,
  CONTROLLER: 7, // controller + memory card
  SIO: 8,
  SPU: 9,
  PIO: 10, // lightpen / PIO
};

export class Interrupts {
  constructor() {
    this.stat = 0;
    this.mask = 0;
    // `line` caches (stat & mask) != 0 so the CPU can test one plain boolean
    // per instruction instead of calling a function — this is on the hottest
    // path in the whole emulator.
    this.line = false;
  }

  update() { this.line = (this.stat & this.mask) !== 0; }

  // A device raises its interrupt line.
  raise(bit) {
    this.stat = (this.stat | (1 << bit)) & 0x7ff;
    this.update();
  }

  // CPU-side write to I_STAT: acknowledge. Bits can only be cleared: a written
  // 0 clears the bit, a written 1 leaves it untouched.
  writeStat(v) {
    this.stat = (this.stat & v) & 0x7ff;
    this.update();
  }

  writeMask(v) {
    this.mask = v & 0x7ff;
    this.update();
  }

  // True when at least one requested-and-enabled interrupt is waiting.
  pending() {
    return this.line;
  }
}
