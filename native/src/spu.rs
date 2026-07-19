//! SPU — stub for now. Port target: `src/spu.js`.

pub struct Spu {}

impl Default for Spu {
    fn default() -> Self {
        Self::new()
    }
}

impl Spu {
    pub fn new() -> Self {
        Spu {}
    }

    pub fn load(&mut self, _addr: u32, _size: u32) -> u32 {
        0
    }
    pub fn store(&mut self, _addr: u32, _size: u32, _v: u32) {}
    pub fn dma_read(&mut self) -> u32 {
        0
    }
    pub fn dma_write(&mut self, _v: u32) {}
}
