//! The memory bus (MMU). Port of `src/mmu.js`.
//!
//! A 32-bit address space with several mirrors of the same physical memory. The
//! top 3 bits of a virtual address select a "segment" (KUSEG/KSEG0/KSEG1/KSEG2)
//! that all view the same low physical memory; we collapse that with a per-region
//! AND mask, then dispatch on the physical address.

use crate::bios::Bios;
use crate::cdrom::Cdrom;
use crate::dma::Dma;
use crate::gpu::Gpu;
use crate::interrupts::Interrupts;
use crate::sio::Sio;
use crate::spu::Spu;
use crate::timers::Timers;

/// AND mask applied based on the top 3 bits of the address (addr >> 29).
const REGION_MASK: [u32; 8] = [
    0xffff_ffff, 0xffff_ffff, 0xffff_ffff, 0xffff_ffff, // KUSEG (identity)
    0x7fff_ffff, // KSEG0
    0x1fff_ffff, // KSEG1
    0xffff_ffff, 0xffff_ffff, // KSEG2
];

pub const RAM_SIZE: usize = 2 * 1024 * 1024; // 2 MB
pub const BIOS_SIZE: usize = 512 * 1024; // 512 KB
pub const SCRATCH_SIZE: usize = 1024; // 1 KB

/// A few bytes of tail padding so an aligned word/halfword read near the end of
/// a region never indexes out of bounds.
const PAD: usize = 4;

pub struct Bus {
    ram: Box<[u8]>,
    scratch: Box<[u8]>,
    bios_rom: Box<[u8]>,
    mem_control: [u32; 9],
    ram_size: u32,
    cache_control: u32,

    pub intc: Interrupts,
    pub timers: Timers,
    pub dma: Dma,
    pub gpu: Gpu,
    pub cdrom: Cdrom,
    pub spu: Spu,
    pub sio: Sio,
    pub bios: Bios,
}

impl Default for Bus {
    fn default() -> Self {
        Self::new()
    }
}

impl Bus {
    pub fn new() -> Self {
        Bus {
            ram: vec![0u8; RAM_SIZE + PAD].into_boxed_slice(),
            scratch: vec![0u8; SCRATCH_SIZE + PAD].into_boxed_slice(),
            bios_rom: vec![0u8; BIOS_SIZE + PAD].into_boxed_slice(),
            mem_control: [0; 9],
            ram_size: 0x0000_0b88,
            cache_control: 0,
            intc: Interrupts::new(),
            timers: Timers::new(),
            dma: Dma::new(),
            gpu: Gpu::new(),
            cdrom: Cdrom::new(),
            spu: Spu::new(),
            sio: Sio::new(),
            bios: Bios::new(),
        }
    }

    pub fn load_bios(&mut self, bytes: &[u8]) {
        assert!(
            bytes.len() == BIOS_SIZE,
            "BIOS must be exactly {BIOS_SIZE} bytes, got {}",
            bytes.len()
        );
        self.bios_rom[..BIOS_SIZE].copy_from_slice(bytes);
    }

    /// Direct RAM access, for the DMA engine and the EXE loader.
    pub fn ram_mut(&mut self) -> &mut [u8] {
        &mut self.ram[..RAM_SIZE]
    }

    /// Collapse a virtual address to its physical address.
    #[inline]
    pub fn mask(&self, addr: u32) -> u32 {
        addr & REGION_MASK[(addr >> 29) as usize]
    }

    // Fast instruction-fetch reads (offset already masked and word-aligned).
    #[inline]
    pub fn read_ram_word(&self, off: u32) -> u32 {
        let a = off as usize;
        u32::from_le_bytes([self.ram[a], self.ram[a + 1], self.ram[a + 2], self.ram[a + 3]])
    }
    #[inline]
    pub fn read_bios_word(&self, off: u32) -> u32 {
        let a = off as usize;
        u32::from_le_bytes([
            self.bios_rom[a],
            self.bios_rom[a + 1],
            self.bios_rom[a + 2],
            self.bios_rom[a + 3],
        ])
    }

    // ---- reads -------------------------------------------------------------
    pub fn load32(&mut self, addr: u32) -> u32 {
        let p = self.mask(addr);
        if p < 0x0080_0000 {
            let a = (p & (RAM_SIZE as u32 - 1)) as usize;
            return u32::from_le_bytes([self.ram[a], self.ram[a + 1], self.ram[a + 2], self.ram[a + 3]]);
        }
        if (0x1fc0_0000..0x1fc8_0000).contains(&p) {
            let a = (p - 0x1fc0_0000) as usize;
            return u32::from_le_bytes([
                self.bios_rom[a],
                self.bios_rom[a + 1],
                self.bios_rom[a + 2],
                self.bios_rom[a + 3],
            ]);
        }
        if (0x1f80_0000..0x1f80_0400).contains(&p) {
            let a = (p - 0x1f80_0000) as usize;
            return u32::from_le_bytes([
                self.scratch[a],
                self.scratch[a + 1],
                self.scratch[a + 2],
                self.scratch[a + 3],
            ]);
        }
        if (0x1f80_1000..0x1f80_3000).contains(&p) {
            return self.load_io(p, 32);
        }
        if (0x1f00_0000..0x1f80_0000).contains(&p) {
            return 0xffff_ffff; // expansion 1 (open bus)
        }
        self.unhandled_read(p, 32)
    }

    pub fn load16(&mut self, addr: u32) -> u32 {
        let p = self.mask(addr);
        if p < 0x0080_0000 {
            let a = (p & (RAM_SIZE as u32 - 1)) as usize;
            return u16::from_le_bytes([self.ram[a], self.ram[a + 1]]) as u32;
        }
        if (0x1fc0_0000..0x1fc8_0000).contains(&p) {
            let a = (p - 0x1fc0_0000) as usize;
            return u16::from_le_bytes([self.bios_rom[a], self.bios_rom[a + 1]]) as u32;
        }
        if (0x1f80_0000..0x1f80_0400).contains(&p) {
            let a = (p - 0x1f80_0000) as usize;
            return u16::from_le_bytes([self.scratch[a], self.scratch[a + 1]]) as u32;
        }
        if (0x1f80_1000..0x1f80_3000).contains(&p) {
            return self.load_io(p, 16) & 0xffff;
        }
        if (0x1f00_0000..0x1f80_0000).contains(&p) {
            return 0xffff;
        }
        self.unhandled_read(p, 16)
    }

    pub fn load8(&mut self, addr: u32) -> u32 {
        let p = self.mask(addr);
        if p < 0x0080_0000 {
            return self.ram[(p & (RAM_SIZE as u32 - 1)) as usize] as u32;
        }
        if (0x1fc0_0000..0x1fc8_0000).contains(&p) {
            return self.bios_rom[(p - 0x1fc0_0000) as usize] as u32;
        }
        if (0x1f80_0000..0x1f80_0400).contains(&p) {
            return self.scratch[(p - 0x1f80_0000) as usize] as u32;
        }
        if (0x1f80_1000..0x1f80_3000).contains(&p) {
            return self.load_io(p, 8) & 0xff;
        }
        if (0x1f00_0000..0x1f80_0000).contains(&p) {
            return 0xff;
        }
        self.unhandled_read(p, 8)
    }

    // ---- writes ------------------------------------------------------------
    pub fn store32(&mut self, addr: u32, v: u32) {
        let p = self.mask(addr);
        if p < 0x0080_0000 {
            let a = (p & (RAM_SIZE as u32 - 1)) as usize;
            self.ram[a..a + 4].copy_from_slice(&v.to_le_bytes());
            return;
        }
        if (0x1f80_0000..0x1f80_0400).contains(&p) {
            let a = (p - 0x1f80_0000) as usize;
            self.scratch[a..a + 4].copy_from_slice(&v.to_le_bytes());
            return;
        }
        if (0x1f80_1000..0x1f80_3000).contains(&p) {
            self.store_io(p, 32, v);
            return;
        }
        if (0x1fc0_0000..0x1fc8_0000).contains(&p) {
            return; // BIOS is read-only
        }
        if p == 0xfffe_0130 {
            self.cache_control = v;
            return;
        }
        self.unhandled_write(p, 32, v);
    }

    pub fn store16(&mut self, addr: u32, v: u32) {
        let p = self.mask(addr);
        if p < 0x0080_0000 {
            let a = (p & (RAM_SIZE as u32 - 1)) as usize;
            self.ram[a..a + 2].copy_from_slice(&(v as u16).to_le_bytes());
            return;
        }
        if (0x1f80_0000..0x1f80_0400).contains(&p) {
            let a = (p - 0x1f80_0000) as usize;
            self.scratch[a..a + 2].copy_from_slice(&(v as u16).to_le_bytes());
            return;
        }
        if (0x1f80_1000..0x1f80_3000).contains(&p) {
            self.store_io(p, 16, v & 0xffff);
            return;
        }
        if (0x1fc0_0000..0x1fc8_0000).contains(&p) {
            return;
        }
        self.unhandled_write(p, 16, v);
    }

    pub fn store8(&mut self, addr: u32, v: u32) {
        let p = self.mask(addr);
        if p < 0x0080_0000 {
            self.ram[(p & (RAM_SIZE as u32 - 1)) as usize] = v as u8;
            return;
        }
        if (0x1f80_0000..0x1f80_0400).contains(&p) {
            self.scratch[(p - 0x1f80_0000) as usize] = v as u8;
            return;
        }
        if (0x1f80_1000..0x1f80_3000).contains(&p) {
            self.store_io(p, 8, v & 0xff);
            return;
        }
        if (0x1f00_0000..0x1f80_0000).contains(&p) {
            return; // expansion 1
        }
        if (0x1fc0_0000..0x1fc8_0000).contains(&p) {
            return;
        }
        self.unhandled_write(p, 8, v);
    }

    // ---- I/O register dispatch --------------------------------------------
    fn load_io(&mut self, p: u32, size: u32) -> u32 {
        if (0x1f80_1000..=0x1f80_1023).contains(&p) {
            return self.mem_control[((p - 0x1f80_1000) >> 2) as usize];
        }
        if p == 0x1f80_1060 {
            return self.ram_size;
        }
        if p == 0x1f80_1070 {
            return self.intc.stat;
        }
        if p == 0x1f80_1074 {
            return self.intc.mask;
        }
        if (0x1f80_1080..=0x1f80_10ff).contains(&p) {
            return self.dma.load(p, size);
        }
        if (0x1f80_1100..=0x1f80_112f).contains(&p) {
            return self.timers.load(p, size);
        }
        if p == 0x1f80_1810 {
            return self.gpu.read_gp0();
        }
        if p == 0x1f80_1814 {
            return self.gpu.read_gp1();
        }
        if (0x1f80_1800..=0x1f80_1803).contains(&p) {
            return self.cdrom.load(p, size);
        }
        if (0x1f80_1c00..=0x1f80_1fff).contains(&p) {
            return self.spu.load(p, size);
        }
        if (0x1f80_1040..=0x1f80_104f).contains(&p) {
            return self.sio.load(p, size);
        }
        self.unhandled_read(p, size)
    }

    fn store_io(&mut self, p: u32, size: u32, v: u32) {
        if (0x1f80_1000..=0x1f80_1023).contains(&p) {
            self.mem_control[((p - 0x1f80_1000) >> 2) as usize] = v;
            return;
        }
        if p == 0x1f80_1060 {
            self.ram_size = v;
            return;
        }
        if p == 0x1f80_1070 {
            self.intc.write_stat(v);
            return;
        }
        if p == 0x1f80_1074 {
            self.intc.write_mask(v);
            return;
        }
        if (0x1f80_1080..=0x1f80_10ff).contains(&p) {
            self.dma.store(
                p,
                size,
                v,
                &mut self.ram[..RAM_SIZE],
                &mut self.gpu,
                &mut self.spu,
                &mut self.cdrom,
                &mut self.intc,
            );
            return;
        }
        if (0x1f80_1100..=0x1f80_112f).contains(&p) {
            self.timers.store(p, size, v);
            return;
        }
        if p == 0x1f80_1810 {
            self.gpu.write_gp0(v);
            return;
        }
        if p == 0x1f80_1814 {
            self.gpu.write_gp1(v);
            return;
        }
        if (0x1f80_1800..=0x1f80_1803).contains(&p) {
            self.cdrom.store(p, size, v, &mut self.intc);
            return;
        }
        if (0x1f80_1c00..=0x1f80_1fff).contains(&p) {
            self.spu.store(p, size, v);
            return;
        }
        if (0x1f80_1040..=0x1f80_104f).contains(&p) {
            self.sio.store(p, size, v, &mut self.intc);
            return;
        }
        self.unhandled_write(p, size, v);
    }

    fn unhandled_read(&self, _p: u32, _size: u32) -> u32 {
        0
    }
    fn unhandled_write(&self, _p: u32, _size: u32, _v: u32) {}

    // ---- scheduler helpers: step peripherals with the shared INTC ----------
    pub fn step_timers(&mut self, cycles: i64) {
        self.timers.step(cycles, &mut self.intc);
    }
    pub fn step_cdrom(&mut self, cycles: i64) {
        self.cdrom.step(cycles, &mut self.intc);
    }
    pub fn step_sio(&mut self, cycles: i64) {
        self.sio.step(cycles, &mut self.intc);
    }
    pub fn step_dma(&mut self, cycles: i64) {
        // Split the RAM slice out so the DMA engine can hold RAM and a device
        // borrow simultaneously (disjoint fields of Bus).
        let (ram, gpu, spu, cdrom, intc) =
            (&mut self.ram[..RAM_SIZE], &mut self.gpu, &mut self.spu, &mut self.cdrom, &mut self.intc);
        self.dma.step(cycles, ram, gpu, spu, cdrom, intc);
    }
}
