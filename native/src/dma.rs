//! The DMA controller. Port of `src/dma.js`.
//!
//! Seven channels (0 MDECin, 1 MDECout, 2 GPU, 3 CD-ROM, 4 SPU, 5 PIO, 6 OTC)
//! move blocks between RAM and a device. Sync modes: 0 burst, 1 block,
//! 2 linked-list (the GPU command-list walk). Channel 6 (OTC) writes a backwards
//! linked empty list into RAM.
//!
//! Cross-device access (RAM + the target device + INTC) is passed in as explicit
//! `&mut` arguments; these are disjoint fields of `Bus`.

use crate::cdrom::Cdrom;
use crate::gpu::Gpu;
use crate::interrupts::{irq, Interrupts};
use crate::spu::Spu;

#[inline]
fn rd32(ram: &[u8], addr: u32) -> u32 {
    let a = (addr & 0x1f_fffc) as usize;
    u32::from_le_bytes([ram[a], ram[a + 1], ram[a + 2], ram[a + 3]])
}
#[inline]
fn wr32(ram: &mut [u8], addr: u32, v: u32) {
    let a = (addr & 0x1f_fffc) as usize;
    ram[a..a + 4].copy_from_slice(&v.to_le_bytes());
}

pub struct Dma {
    madr: [u32; 7],
    bcr: [u32; 7],
    chcr: [u32; 7],
    dpcr: u32,
    dicr: u32,
    irq_line: bool,
    // deferred linked-list transfer state
    list_ch: i32,
    list_delay: i64,
}

impl Default for Dma {
    fn default() -> Self {
        Self::new()
    }
}

impl Dma {
    pub fn new() -> Self {
        Dma {
            madr: [0; 7],
            bcr: [0; 7],
            chcr: [0; 7],
            dpcr: 0x0765_4321, // per-channel priority + enable (power-on default)
            dicr: 0,
            irq_line: false,
            list_ch: -1,
            list_delay: 0,
        }
    }

    pub fn load(&self, addr: u32, _size: u32) -> u32 {
        let off = addr & 0xff;
        if off == 0xf0 {
            return self.dpcr;
        }
        if off == 0xf4 {
            return self.read_dicr();
        }
        let ch = ((off - 0x80) >> 4) as usize;
        match off & 0xf {
            0x0 => self.madr[ch],
            0x4 => self.bcr[ch],
            0x8 => self.chcr[ch],
            _ => 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn store(
        &mut self,
        addr: u32,
        _size: u32,
        v: u32,
        ram: &mut [u8],
        gpu: &mut Gpu,
        spu: &mut Spu,
        cdrom: &mut Cdrom,
        intc: &mut Interrupts,
    ) {
        let off = addr & 0xff;
        if off == 0xf0 {
            self.dpcr = v;
            return;
        }
        if off == 0xf4 {
            self.write_dicr(v, intc);
            return;
        }
        let ch = ((off - 0x80) >> 4) as usize;
        match off & 0xf {
            0x0 => self.madr[ch] = v & 0xff_ffff,
            0x4 => self.bcr[ch] = v,
            0x8 => {
                self.chcr[ch] = v;
                self.maybe_start(ch, ram, gpu, spu, cdrom, intc);
            }
            _ => {}
        }
    }

    fn channel_enabled(&self, ch: usize) -> bool {
        (self.dpcr >> (ch * 4 + 3)) & 1 != 0
    }

    fn maybe_start(
        &mut self,
        ch: usize,
        ram: &mut [u8],
        gpu: &mut Gpu,
        spu: &mut Spu,
        cdrom: &mut Cdrom,
        intc: &mut Interrupts,
    ) {
        let chcr = self.chcr[ch];
        let start = (chcr >> 24) & 1; // busy/enable
        let sync = (chcr >> 9) & 3;
        let trigger = (chcr >> 28) & 1; // manual trigger (burst mode only)
        if start == 0 {
            return;
        }
        if sync == 0 && trigger == 0 {
            return; // burst mode waits for the trigger bit
        }
        if !self.channel_enabled(ch) {
            return;
        }
        self.run_channel(ch, ram, gpu, spu, cdrom, intc);
    }

    fn run_channel(
        &mut self,
        ch: usize,
        ram: &mut [u8],
        gpu: &mut Gpu,
        spu: &mut Spu,
        cdrom: &mut Cdrom,
        intc: &mut Interrupts,
    ) {
        let chcr = self.chcr[ch];
        let sync = (chcr >> 9) & 3;

        if ch == 6 {
            self.run_otc(ram);
        } else if sync == 2 {
            // Linked-list (GPU): defer the walk a short grace period, then run it
            // atomically — a cycle-paced walk against a free-running CPU is worse
            // (the game laps the walker and relinks the live list under it).
            self.list_ch = ch as i32;
            self.list_delay = 49152;
            return; // busy bit stays set until the deferred walk completes
        } else {
            self.run_block(ch, sync, ram, gpu, spu, cdrom);
        }

        self.chcr[ch] &= !((1 << 24) | (1 << 28));
        self.finish_irq(ch, intc);
    }

    pub fn step(
        &mut self,
        cycles: i64,
        ram: &mut [u8],
        gpu: &mut Gpu,
        spu: &mut Spu,
        _cdrom: &mut Cdrom,
        intc: &mut Interrupts,
    ) {
        if self.list_ch < 0 {
            return;
        }
        self.list_delay -= cycles;
        if self.list_delay > 0 {
            return;
        }

        let ch = self.list_ch as usize;
        self.list_ch = -1;
        let mut addr = self.madr[ch] & 0x1f_fffc;
        let mut guard = 0;
        while guard < 0x10_0000 {
            guard += 1;
            let header = rd32(ram, addr);
            let mut count = header >> 24;
            let mut a = addr;
            while count > 0 {
                count -= 1;
                a = (a + 4) & 0x1f_fffc;
                let word = rd32(ram, a);
                self.device_write(ch, word, gpu, spu);
            }
            if header & 0x80_0000 != 0 {
                break; // end marker
            }
            addr = header & 0x1f_fffc;
        }
        self.madr[ch] = 0xff_ffff;
        self.chcr[ch] &= !((1 << 24) | (1 << 28));
        self.finish_irq(ch, intc);
    }

    fn run_otc(&mut self, ram: &mut [u8]) {
        let mut addr = self.madr[6] & 0x1f_fffc;
        let mut count = self.bcr[6] & 0xffff;
        if count == 0 {
            count = 0x1_0000;
        }
        for i in 0..count {
            let val = if i == count - 1 {
                0xff_ffff
            } else {
                addr.wrapping_sub(4) & 0xff_ffff
            };
            wr32(ram, addr, val);
            addr = addr.wrapping_sub(4) & 0x1f_fffc;
        }
    }

    fn run_block(
        &mut self,
        ch: usize,
        sync: u32,
        ram: &mut [u8],
        gpu: &mut Gpu,
        spu: &mut Spu,
        cdrom: &mut Cdrom,
    ) {
        let chcr = self.chcr[ch];
        let to_ram = (chcr & 1) == 0; // bit0: 0 = device -> RAM
        let step: i32 = if chcr & 2 != 0 { -4 } else { 4 };
        let mut addr = self.madr[ch] & 0x1f_fffc;

        let words = if sync == 0 {
            let w = self.bcr[ch] & 0xffff;
            if w == 0 {
                0x1_0000
            } else {
                w
            }
        } else {
            (self.bcr[ch] & 0xffff) * (self.bcr[ch] >> 16)
        };

        for _ in 0..words {
            if to_ram {
                let v = self.device_read(ch, gpu, spu, cdrom);
                wr32(ram, addr, v);
            } else {
                let v = rd32(ram, addr);
                self.device_write(ch, v, gpu, spu);
            }
            addr = ((addr as i32).wrapping_add(step) as u32) & 0x1f_fffc;
        }
        self.madr[ch] = addr;
    }

    fn device_write(&self, ch: usize, word: u32, gpu: &mut Gpu, spu: &mut Spu) {
        if ch == 2 {
            gpu.write_gp0(word);
        } else if ch == 4 {
            spu.dma_write(word);
        }
    }
    fn device_read(&self, ch: usize, gpu: &mut Gpu, spu: &mut Spu, cdrom: &mut Cdrom) -> u32 {
        match ch {
            2 => gpu.read_gp0(),
            3 => cdrom.dma_read(),
            4 => spu.dma_read(),
            _ => 0,
        }
    }

    // ---- DMA interrupt register (DICR) ------------------------------------
    fn read_dicr(&self) -> u32 {
        let force = (self.dicr >> 15) & 1;
        let enable = (self.dicr >> 16) & 0x7f;
        let flags = (self.dicr >> 24) & 0x7f;
        let master = (self.dicr >> 23) & 1;
        let irq = force != 0 || (master != 0 && (enable & flags) != 0);
        (self.dicr & 0x00ff_803f) | (flags << 24) | ((irq as u32) << 31)
    }

    fn write_dicr(&mut self, v: u32, intc: &mut Interrupts) {
        let old_flags = (self.dicr >> 24) & 0x7f;
        let ack = (v >> 24) & 0x7f; // writing 1 to a flag clears it
        let new_flags = old_flags & !ack;
        self.dicr = (v & 0x00ff_803f) | (new_flags << 24);
        self.update_irq(intc);
    }

    fn finish_irq(&mut self, ch: usize, intc: &mut Interrupts) {
        let enable = (self.dicr >> 16) & 0x7f;
        if (enable >> ch) & 1 != 0 {
            self.dicr |= 1 << (24 + ch); // raise this channel's flag
        }
        self.update_irq(intc);
    }

    fn update_irq(&mut self, intc: &mut Interrupts) {
        let irq_now = (self.read_dicr() >> 31) & 1 != 0;
        if irq_now && !self.irq_line {
            intc.raise(irq::DMA); // 0 -> 1 edge
        }
        self.irq_line = irq_now;
    }
}
