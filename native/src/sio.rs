//! SIO0: controllers and memory cards. Port of `src/sio.js`.
//!
//! The controller port is a tiny synchronous serial bus: the CPU sends a byte
//! and simultaneously receives one back. Reading a digital pad is a fixed
//! handshake:
//!
//!   TX 0x01 -> RX 0xFF   (address the controller)
//!   TX 0x42 -> RX 0x41   (read command; 0x41 = digital pad id)
//!   TX 0x00 -> RX 0x5A   (id tail marker)
//!   TX 0x00 -> RX buttonsLo
//!   TX 0x00 -> RX buttonsHi
//!
//! Buttons are active-LOW (a 0 bit means pressed). After each exchange the pad
//! pulses /ACK, which raises the controller interrupt - games wait on that.
//!
//! We implement one digital pad on port 1 and report "no device" for the memory
//! card, which is enough for a game to detect its controller.

use std::collections::VecDeque;

use crate::interrupts::{irq, Interrupts};

// button bit masks (active low); exposed so a front-end can press them
pub mod pad {
    pub const SELECT: u32 = 1 << 0;
    pub const L3: u32 = 1 << 1;
    pub const R3: u32 = 1 << 2;
    pub const START: u32 = 1 << 3;
    pub const UP: u32 = 1 << 4;
    pub const RIGHT: u32 = 1 << 5;
    pub const DOWN: u32 = 1 << 6;
    pub const LEFT: u32 = 1 << 7;
    pub const L2: u32 = 1 << 8;
    pub const R2: u32 = 1 << 9;
    pub const L1: u32 = 1 << 10;
    pub const R1: u32 = 1 << 11;
    pub const TRIANGLE: u32 = 1 << 12;
    pub const CIRCLE: u32 = 1 << 13;
    pub const CROSS: u32 = 1 << 14;
    pub const SQUARE: u32 = 1 << 15;
}

pub struct Sio {
    rx: VecDeque<u8>,
    mode: u32,
    ctrl: u32,
    baud: u32,
    seq: u32,
    device: u32, // 0=none 1=pad
    buttons: u32, // all released
    ack: bool,
    // A real pad pulses /ACK ~100+ cycles AFTER each byte, and the pulse itself
    // lasts only a few microseconds before the line releases. Both halves
    // matter: an instant ACK gets cleared by the library's own IRQ-ack step,
    // and a latched (never-releasing) level breaks libraries that edge-detect
    // the pulse on the next byte. So: delay, assert, then auto-release.
    ack_delay: i64,
    ack_release: i64,
}

impl Default for Sio {
    fn default() -> Self {
        Self::new()
    }
}

impl Sio {
    pub fn new() -> Self {
        Sio {
            rx: VecDeque::new(),
            mode: 0,
            ctrl: 0,
            baud: 0,
            seq: 0,
            device: 0,
            buttons: 0xffff,
            ack: false,
            ack_delay: 0,
            ack_release: 0,
        }
    }

    // called from the machine scheduler with elapsed CPU cycles
    pub fn step(&mut self, cycles: i64, intc: &mut Interrupts) {
        if self.ack_delay > 0 {
            self.ack_delay -= cycles;
            if self.ack_delay <= 0 {
                self.ack_delay = 0;
                self.ack = true; // /ACK goes active...
                self.ack_release = 96; // ...and releases on its own shortly after
                intc.raise(irq::CONTROLLER);
            }
        } else if self.ack_release > 0 {
            self.ack_release -= cycles;
            if self.ack_release <= 0 {
                self.ack_release = 0;
                self.ack = false;
            }
        }
    }

    pub fn load(&mut self, addr: u32, _size: u32) -> u32 {
        match addr & 0xf {
            0x0 => self.rx.pop_front().map(|b| b as u32).unwrap_or(0xff), // RX data
            0x4 => {
                // JOY_STAT
                let mut s = 0x5; // TX ready + TX empty
                if !self.rx.is_empty() {
                    s |= 0x2; // RX FIFO not empty
                }
                if self.ack {
                    s |= 0x80; // /ACK level
                }
                s
            }
            0x8 => self.mode,
            0xa => self.ctrl,
            0xe => self.baud,
            _ => 0,
        }
    }

    pub fn store(&mut self, addr: u32, _size: u32, v: u32, _intc: &mut Interrupts) {
        match addr & 0xf {
            0x0 => self.exchange(v & 0xff), // TX data
            0x8 => self.mode = v & 0xffff,
            0xa => {
                self.ctrl = v & 0xffff;
                if v & 0x10 != 0 {
                    self.ack = false; // acknowledge IRQ
                }
                if v & 0x40 != 0 {
                    self.reset(); // reset
                }
                if v & 0x02 == 0 {
                    // deselect
                    self.seq = 0;
                    self.device = 0;
                }
            }
            0xe => self.baud = v & 0xffff,
            _ => {}
        }
    }

    fn reset(&mut self) {
        self.rx.clear();
        self.seq = 0;
        self.device = 0;
        self.ack = false;
    }

    fn exchange(&mut self, tx: u32) {
        let mut resp: u8 = 0xff;
        if self.seq == 0 {
            if tx == 0x01 {
                self.device = 1; // controller
                self.seq = 1;
            } else {
                self.device = 0; // 0x81 = memory card -> absent
            }
        } else if self.device == 1 {
            match self.seq {
                // 0x42 = read; 0x43 = config probe - a digital pad answers both alike
                1 => {
                    if tx == 0x42 || tx == 0x43 {
                        resp = 0x41;
                        self.seq = 2;
                    } else {
                        self.seq = 0;
                    }
                }
                2 => {
                    resp = 0x5a;
                    self.seq = 3;
                }
                3 => {
                    resp = (self.buttons & 0xff) as u8;
                    self.seq = 4;
                }
                4 => {
                    resp = ((self.buttons >> 8) & 0xff) as u8;
                    self.seq = 0;
                }
                _ => {}
            }
        }
        self.rx.push_back(resp);
        if self.device != 0 {
            self.ack_delay = 300; // /ACK arrives ~300 cycles later
        }
    }

    pub fn set_button(&mut self, mask: u32, pressed: bool) {
        if pressed {
            self.buttons &= !mask;
        } else {
            self.buttons |= mask;
        }
    }
}
