//! The whole machine, wired together. Port of `src/psx.js`.
//!
//! Constructs every subsystem and exposes step()/run()/run_frame(). This is the
//! single place time moves forward, so devices stay in lockstep with the CPU.

use crate::bus::Bus;
use crate::cpu::Cpu;
use crate::disc::Disc;
use crate::gpu::Frame;
use crate::interrupts::irq;

/// The CPU runs at ~33.8688 MHz and the screen refreshes ~60 Hz, so a frame is
/// roughly this many CPU cycles (one "cycle" per instruction — a simplification).
const CYCLES_PER_FRAME: u32 = 564_480;

pub struct Psx {
    pub cpu: Cpu,
    pub bus: Bus,
    pub cycles_per_frame: u32,
    pub frame_cycles: u32,
    pub frame_ready: bool,
}

impl Default for Psx {
    fn default() -> Self {
        Self::new()
    }
}

impl Psx {
    pub fn new() -> Self {
        Psx {
            cpu: Cpu::new(),
            bus: Bus::new(),
            cycles_per_frame: CYCLES_PER_FRAME,
            frame_cycles: 0,
            frame_ready: false,
        }
    }

    /// One scheduler tick: run one CPU instruction, advance the peripherals, and
    /// fire VBLANK at the end of each frame.
    pub fn step(&mut self) {
        self.cpu_step();
        self.bus.step_timers(1);
        self.bus.step_cdrom(1);
        self.bus.step_sio(1);
        self.bus.step_dma(1);

        self.frame_cycles += 1;
        if self.frame_cycles >= self.cycles_per_frame {
            self.frame_cycles -= self.cycles_per_frame;
            self.on_vblank();
        }
    }

    /// Run n instructions with peripherals stepped in chunks — the fast path.
    pub fn run(&mut self, n: u32) {
        let mut left = n;
        while left > 0 {
            let chunk = if left < 32 { left } else { 32 };
            for _ in 0..chunk {
                self.cpu_step();
            }
            let c = chunk as i64;
            self.bus.step_timers(c);
            self.bus.step_cdrom(c);
            self.bus.step_sio(c);
            self.bus.step_dma(c);
            self.frame_cycles += chunk;
            if self.frame_cycles >= self.cycles_per_frame {
                self.frame_cycles -= self.cycles_per_frame;
                self.on_vblank();
            }
            left -= chunk;
        }
    }

    fn on_vblank(&mut self) {
        self.bus.intc.raise(irq::VBLANK);
        self.bus.gpu.enter_vblank();
        self.bus.timers.on_vblank();
        self.frame_ready = true;
    }

    /// Run until the next frame boundary; returns the display framebuffer.
    pub fn run_frame(&mut self) -> Frame {
        self.frame_ready = false;
        let mut guard = 0;
        while !self.frame_ready && guard < 5000 {
            self.run(4096);
            guard += 1;
        }
        self.bus.gpu.get_rgba()
    }

    /// Install a real BIOS ROM. The HLE hook stays ON — it only fires while the
    /// kernel's A0/B0/C0 dispatcher slots are still empty (the early bootstrap).
    pub fn load_bios(&mut self, bytes: &[u8]) {
        self.bus.load_bios(bytes);
        self.bus.bios.rom_loaded = true;
        self.bus.bios.hle_enabled = true;
    }

    /// Insert a disc.
    pub fn load_disc(&mut self, disc: Disc) {
        self.bus.cdrom.set_disc(disc);
    }

    /// Press/release a controller button.
    pub fn set_button(&mut self, mask: u32, pressed: bool) {
        self.bus.sio.set_button(mask, pressed);
    }
}
