//! CD-ROM — stub for now. Port target: `src/cdrom.js`.

use crate::disc::Disc;
use crate::interrupts::Interrupts;

pub struct Cdrom {
    _disc: Option<Disc>,
}

impl Default for Cdrom {
    fn default() -> Self {
        Self::new()
    }
}

impl Cdrom {
    pub fn new() -> Self {
        Cdrom { _disc: None }
    }

    pub fn load(&mut self, _addr: u32, _size: u32) -> u32 {
        0
    }
    pub fn store(&mut self, _addr: u32, _size: u32, _v: u32, _intc: &mut Interrupts) {}
    pub fn dma_read(&mut self) -> u32 {
        0
    }
    pub fn step(&mut self, _cycles: i64, _intc: &mut Interrupts) {}
    pub fn set_disc(&mut self, disc: Disc) {
        self._disc = Some(disc);
    }
}
