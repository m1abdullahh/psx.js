//! SIO — controllers / memory cards. Stub for now. Port target: `src/sio.js`.

use crate::interrupts::Interrupts;

pub struct Sio {}

impl Default for Sio {
    fn default() -> Self {
        Self::new()
    }
}

impl Sio {
    pub fn new() -> Self {
        Sio {}
    }

    pub fn load(&mut self, _addr: u32, _size: u32) -> u32 {
        0xffff
    }
    pub fn store(&mut self, _addr: u32, _size: u32, _v: u32, _intc: &mut Interrupts) {}
    pub fn step(&mut self, _cycles: i64, _intc: &mut Interrupts) {}
    pub fn set_button(&mut self, _mask: u32, _pressed: bool) {}
}
