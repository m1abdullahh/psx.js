//! GPU — stub for now; the command layer + software rasterizer land in a later
//! milestone. Read/write behave like the JS default "ready" GPU so the BIOS/boot
//! path keeps running. Port target: `src/gpu.js`.

pub struct Gpu {
    pub frame_ready: bool,
}

impl Default for Gpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Gpu {
    pub fn new() -> Self {
        Gpu { frame_ready: false }
    }

    pub fn read_gp0(&mut self) -> u32 {
        0
    }
    /// GPUSTAT — report the "ready to receive command / DMA" bits so the BIOS
    /// doesn't spin waiting on the GPU.
    pub fn read_gp1(&mut self) -> u32 {
        0x1480_2000
    }
    pub fn write_gp0(&mut self, _v: u32) {}
    pub fn write_gp1(&mut self, _v: u32) {}

    pub fn enter_vblank(&mut self) {
        self.frame_ready = true;
    }
}
