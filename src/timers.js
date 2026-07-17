// timers.js — the three "root counters".
//
// The Game Boy had two timers (DIV and TIMA); the PS1 has three, each a 16-bit
// counter with a target value and a mode register that decides what clocks it,
// when it resets, and when it raises an interrupt. They're used for audio
// pacing, scanline effects, and general timekeeping.
//
// Registers (each timer N at 0x1F801100 + N*0x10):
//   +0  current value        (16-bit)
//   +4  mode / control
//   +8  target value
//
// Mode bits we act on:
//   bit 3  reset counter to 0 when it hits the target (else it wraps at 0xFFFF)
//   bit 4  raise IRQ when value == target
//   bit 5  raise IRQ when value == 0xFFFF
//   bit 6  IRQ repeat (0 = one-shot until mode is rewritten)
//   bit 8-9 clock source
//   bit 11 (read) reached-target flag     bit 12 (read) reached-0xFFFF flag
//
// Clock sources: timer 2 can run at sysclock or sysclock/8; timers 0 and 1 can
// use the GPU's dot-clock / h-blank. Precise GPU-derived clocks need the pixel
// timing we don't model, so those fall back to the system clock — good enough
// for timekeeping, not for cycle-exact scanline tricks (documented limitation).

import { IRQ } from './interrupts.js';

// Rough CPU-cycles per GPU dot and per scanline (h-blank), ~33.87 MHz clock.
const CYCLES_PER_DOT = 6;
const CYCLES_PER_HBLANK = 2160;

export class Timers {
  constructor(intc) {
    this.intc = intc;
    this.value = new Uint32Array(3);
    this.mode = new Uint16Array(3);
    this.target = new Uint16Array(3);
    this.frac = new Int32Array(3);      // fractional accumulator for /8 source
    this.irqFired = [false, false, false];
  }

  load(addr, _size) {
    const t = (addr >> 4) & 3;
    switch (addr & 0xf) {
      case 0x0: return this.value[t] & 0xffff;
      case 0x4: {
        const m = this.mode[t];
        this.mode[t] &= ~0x1800; // reading the mode clears the reached-* flags
        return m;
      }
      case 0x8: return this.target[t];
      default: return 0;
    }
  }

  store(addr, _size, v) {
    const t = (addr >> 4) & 3;
    switch (addr & 0xf) {
      case 0x0: this.value[t] = v & 0xffff; break;
      case 0x4:
        // writing mode resets the counter and re-arms the IRQ; bit 10 (IRQ
        // line, active-low) reads back as 1 = "no interrupt pending".
        this.mode[t] = (v & 0x3ff) | 0x400;
        this.value[t] = 0;
        this.irqFired[t] = false;
        break;
      case 0x8: this.target[t] = v & 0xffff; break;
    }
  }

  step(cycles) {
    // Timer 0 can be clocked by the GPU dot-clock, Timer 1 by the h-blank
    // (scanline) rate, and Timer 2 by sysclock/8 — otherwise all run on the
    // system clock. We approximate the dot/h-blank rates from the CPU clock
    // (~33.87 MHz): ~2160 cycles per scanline, ~6 per dot. This is what makes
    // the BIOS's "wait until Timer 1 stops changing" boot loop terminate.
    const src0 = (this.mode[0] >> 8) & 3;
    if (src0 & 1) this.tickScaled(0, cycles, CYCLES_PER_DOT);
    else this.tick(0, cycles);

    const src1 = (this.mode[1] >> 8) & 3;
    if (src1 & 1) this.tickScaled(1, cycles, CYCLES_PER_HBLANK);
    else this.tick(1, cycles);

    const src2 = (this.mode[2] >> 8) & 3;
    if (src2 >= 2) this.tickScaled(2, cycles, 8);
    else this.tick(2, cycles);
  }

  // Advance a timer at (1 / divisor) of the system clock, carrying the remainder.
  tickScaled(t, cycles, divisor) {
    this.frac[t] += cycles;
    const inc = Math.floor(this.frac[t] / divisor);
    if (inc > 0) { this.frac[t] -= inc * divisor; this.tick(t, inc); }
  }

  tick(t, inc) {
    if (inc <= 0) return;
    const before = this.value[t];
    let val = before + inc;
    const target = this.target[t];
    const mode = this.mode[t];
    let irq = false;

    // reached the target value?
    if (target > 0 && before < target && val >= target) {
      this.mode[t] |= 0x800;
      if (mode & 0x10) irq = true;
      if (mode & 0x08) val -= target; // reset-on-target
    }
    // reached the top (0xFFFF) and wrapped?
    if (val >= 0x10000) {
      this.mode[t] |= 0x1000;
      if (mode & 0x20) irq = true;
      val &= 0xffff;
    }

    this.value[t] = val;
    if (irq) this.fireIrq(t);
  }

  fireIrq(t) {
    // one-shot: don't raise again until the mode is rewritten
    if (!(this.mode[t] & 0x40) && this.irqFired[t]) return;
    this.irqFired[t] = true;
    this.mode[t] &= ~0x400; // clear the (active-low) IRQ line bit
    this.intc.raise(IRQ.TIMER0 + t);
  }

  onVBlank() { /* h-blank/dot-clock hooks would live here with full GPU timing */ }
}
