//! The three "root counters". Port of `src/timers.js`.
//!
//! Each is a 16-bit counter with a target and a mode register deciding what
//! clocks it, when it resets, and when it raises an interrupt. GPU-derived
//! clocks (dot / h-blank) are approximated from the CPU clock — good for
//! timekeeping, not cycle-exact scanline tricks.

use crate::interrupts::{irq, Interrupts};

const CYCLES_PER_DOT: i64 = 6;
const CYCLES_PER_HBLANK: i64 = 2160;

pub struct Timers {
    value: [u32; 3],
    mode: [u16; 3],
    target: [u16; 3],
    frac: [i64; 3],
    irq_fired: [bool; 3],
}

impl Default for Timers {
    fn default() -> Self {
        Self::new()
    }
}

impl Timers {
    pub fn new() -> Self {
        Timers {
            value: [0; 3],
            mode: [0; 3],
            target: [0; 3],
            frac: [0; 3],
            irq_fired: [false; 3],
        }
    }

    pub fn load(&mut self, addr: u32, _size: u32) -> u32 {
        let t = ((addr >> 4) & 3) as usize;
        match addr & 0xf {
            0x0 => self.value[t] & 0xffff,
            0x4 => {
                let m = self.mode[t];
                self.mode[t] &= !0x1800; // reading the mode clears the reached-* flags
                m as u32
            }
            0x8 => self.target[t] as u32,
            _ => 0,
        }
    }

    pub fn store(&mut self, addr: u32, _size: u32, v: u32) {
        let t = ((addr >> 4) & 3) as usize;
        match addr & 0xf {
            0x0 => self.value[t] = v & 0xffff,
            0x4 => {
                // writing mode resets the counter and re-arms the IRQ; bit 10
                // (IRQ line, active-low) reads back as 1 = "no interrupt pending".
                self.mode[t] = ((v & 0x3ff) | 0x400) as u16;
                self.value[t] = 0;
                self.irq_fired[t] = false;
            }
            0x8 => self.target[t] = (v & 0xffff) as u16,
            _ => {}
        }
    }

    pub fn step(&mut self, cycles: i64, intc: &mut Interrupts) {
        let src0 = (self.mode[0] >> 8) & 3;
        if src0 & 1 != 0 {
            self.tick_scaled(0, cycles, CYCLES_PER_DOT, intc);
        } else {
            self.tick(0, cycles, intc);
        }

        let src1 = (self.mode[1] >> 8) & 3;
        if src1 & 1 != 0 {
            self.tick_scaled(1, cycles, CYCLES_PER_HBLANK, intc);
        } else {
            self.tick(1, cycles, intc);
        }

        let src2 = (self.mode[2] >> 8) & 3;
        if src2 >= 2 {
            self.tick_scaled(2, cycles, 8, intc);
        } else {
            self.tick(2, cycles, intc);
        }
    }

    fn tick_scaled(&mut self, t: usize, cycles: i64, divisor: i64, intc: &mut Interrupts) {
        self.frac[t] += cycles;
        let inc = self.frac[t] / divisor;
        if inc > 0 {
            self.frac[t] -= inc * divisor;
            self.tick(t, inc, intc);
        }
    }

    fn tick(&mut self, t: usize, inc: i64, intc: &mut Interrupts) {
        if inc <= 0 {
            return;
        }
        let before = self.value[t] as i64;
        let mut val = before + inc;
        let target = self.target[t] as i64;
        let mode = self.mode[t];
        let mut irq = false;

        // reached the target value?
        if target > 0 && before < target && val >= target {
            self.mode[t] |= 0x800;
            if mode & 0x10 != 0 {
                irq = true;
            }
            if mode & 0x08 != 0 {
                val -= target; // reset-on-target
            }
        }
        // reached the top (0xFFFF) and wrapped?
        if val >= 0x10000 {
            self.mode[t] |= 0x1000;
            if mode & 0x20 != 0 {
                irq = true;
            }
            val &= 0xffff;
        }

        self.value[t] = val as u32;
        if irq {
            self.fire_irq(t, intc);
        }
    }

    fn fire_irq(&mut self, t: usize, intc: &mut Interrupts) {
        // one-shot: don't raise again until the mode is rewritten
        if (self.mode[t] & 0x40) == 0 && self.irq_fired[t] {
            return;
        }
        self.irq_fired[t] = true;
        self.mode[t] &= !0x400; // clear the (active-low) IRQ line bit
        intc.raise(irq::TIMER0 + t as u32);
    }

    pub fn on_vblank(&mut self) { /* h-blank/dot-clock hooks with full GPU timing */
    }
}
