//! Coprocessor 0 — the system control processor (exceptions + interrupts).
//! Port of `src/cop0.js`.

#[allow(dead_code)]
pub mod exc {
    pub const INT: u32 = 0x00; // external interrupt
    pub const ADEL: u32 = 0x04; // address error, load / instruction fetch
    pub const ADES: u32 = 0x05; // address error, store
    pub const IBE: u32 = 0x06; // bus error on instruction fetch
    pub const DBE: u32 = 0x07; // bus error on data access
    pub const SYSCALL: u32 = 0x08;
    pub const BREAK: u32 = 0x09;
    pub const RI: u32 = 0x0a; // reserved (illegal) instruction
    pub const COP_UNUSABLE: u32 = 0x0b;
    pub const OVERFLOW: u32 = 0x0c;
}

pub struct Cop0 {
    pub sr: u32,        // reg 12 — Status Register
    pub cause: u32,     // reg 13 — Cause
    pub epc: u32,       // reg 14 — Exception PC
    pub bad_vaddr: u32, // reg 8
    pub misc: [i32; 16],
}

impl Default for Cop0 {
    fn default() -> Self {
        Self::new()
    }
}

impl Cop0 {
    pub fn new() -> Self {
        Self { sr: 0, cause: 0, epc: 0, bad_vaddr: 0, misc: [0; 16] }
    }

    pub fn read(&self, idx: u32) -> u32 {
        match idx {
            8 => self.bad_vaddr,
            12 => self.sr,
            13 => self.cause,
            14 => self.epc,
            15 => 0x0000_0002, // PRID — R3000A processor id
            _ => self.misc[(idx & 15) as usize] as u32,
        }
    }

    pub fn write(&mut self, idx: u32, v: u32) {
        match idx {
            12 => self.sr = v,
            // only the two software-interrupt bits of CAUSE are writable
            13 => self.cause = (self.cause & !0x300) | (v & 0x300),
            14 => self.epc = v,
            8 => self.bad_vaddr = v,
            _ => self.misc[(idx & 15) as usize] = v as i32,
        }
    }

    /// Reflect the interrupt controller's line into CAUSE bit 10 (IP2).
    pub fn set_hardware_irq(&mut self, active: bool) {
        if active {
            self.cause |= 1 << 10;
        } else {
            self.cause &= !(1 << 10);
        }
    }

    pub fn interrupt_pending(&self) -> bool {
        let ip_and_im = (self.cause >> 8) & (self.sr >> 8) & 0xff;
        ip_and_im != 0 && (self.sr & 1) != 0
    }

    /// Enter an exception. Returns the PC to jump to.
    pub fn enter_exception(&mut self, code: u32, pc: u32, in_delay_slot: bool) -> u32 {
        // push the interrupt-enable / mode stack up by two bits
        let stack = self.sr & 0x3f;
        self.sr = (self.sr & !0x3f) | ((stack << 2) & 0x3f);

        // record the cause; preserve the hardware IP bits already in CAUSE
        self.cause = (self.cause & !0x7c) | ((code << 2) & 0x7c);

        if in_delay_slot {
            self.epc = pc.wrapping_sub(4);
            self.cause |= 1 << 31; // BD
        } else {
            self.epc = pc;
            self.cause &= !(1 << 31);
        }

        // BEV (bit 22) selects the ROM vector; otherwise the RAM vector.
        if self.sr & (1 << 22) != 0 {
            0xbfc0_0180
        } else {
            0x8000_0080
        }
    }

    /// RFE: pop the mode stack (re-enable interrupts / leave kernel mode).
    pub fn return_from_exception(&mut self) {
        let stack = self.sr & 0x3f;
        self.sr = (self.sr & !0xf) | (stack >> 2);
    }
}
