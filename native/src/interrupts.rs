//! The interrupt controller (INTC) — I_STAT / I_MASK. Port of `src/interrupts.js`.
//!
//! A device sets its bit in I_STAT; I_MASK gates which bits reach the CPU. When
//! any bit is set in both, the external interrupt line to the CPU goes high.
//! Software acknowledges by writing 0 to a bit — writes to I_STAT can only clear
//! bits, never set them (the classic PS1 gotcha).

#[allow(dead_code)]
pub mod irq {
    pub const VBLANK: u32 = 0;
    pub const GPU: u32 = 1;
    pub const CDROM: u32 = 2;
    pub const DMA: u32 = 3;
    pub const TIMER0: u32 = 4;
    pub const TIMER1: u32 = 5;
    pub const TIMER2: u32 = 6;
    pub const CONTROLLER: u32 = 7; // controller + memory card
    pub const SIO: u32 = 8;
    pub const SPU: u32 = 9;
    pub const PIO: u32 = 10;
}

#[derive(Default)]
pub struct Interrupts {
    pub stat: u32,
    pub mask: u32,
    /// Cached `(stat & mask) != 0` so the CPU tests one boolean per instruction.
    pub line: bool,
}

impl Interrupts {
    pub fn new() -> Self {
        Self::default()
    }

    fn update(&mut self) {
        self.line = (self.stat & self.mask) != 0;
    }

    /// A device raises its interrupt line.
    pub fn raise(&mut self, bit: u32) {
        self.stat = (self.stat | (1 << bit)) & 0x7ff;
        self.update();
    }

    /// CPU-side write to I_STAT: acknowledge. A written 0 clears the bit; a
    /// written 1 leaves it untouched.
    pub fn write_stat(&mut self, v: u32) {
        self.stat = (self.stat & v) & 0x7ff;
        self.update();
    }

    pub fn write_mask(&mut self, v: u32) {
        self.mask = v & 0x7ff;
        self.update();
    }

    pub fn pending(&self) -> bool {
        self.line
    }
}
