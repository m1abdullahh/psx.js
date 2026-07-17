// psx.js — the whole machine, wired together.
//
// Like gameboy.js was for the Game Boy: it constructs every subsystem and
// connects the wires between them (the MMU needs to reach the devices; the CPU
// needs the interrupt line; etc.), then exposes a simple step()/run() loop.
//
// Subsystems are added as the milestones land. P1 wires the CPU, memory, the
// interrupt controller, the GTE and the HLE-BIOS. Timers/DMA/GPU/etc. get
// attached here too as they come online.

import { MMU } from './mmu.js';
import { CPU } from './cpu.js';
import { Interrupts, IRQ } from './interrupts.js';
import { BIOS } from './bios.js';
import { GTE } from './gte.js';
import { Timers } from './timers.js';
import { DMA } from './dma.js';
import { GPU } from './gpu.js';
import { CDROM } from './cdrom.js';
import { SPU } from './spu.js';
import { SIO } from './sio.js';

// The CPU runs at ~33.8688 MHz and the screen refreshes ~60 times a second, so
// a frame is roughly this many CPU cycles. We count one "cycle" per instruction
// (a simplification — real instructions average a bit more), which is close
// enough to drive the VBLANK interrupt and 60 Hz pacing.
const CYCLES_PER_FRAME = 564480;

export class PSX {
  constructor() {
    this.mmu = new MMU();
    this.intc = new Interrupts();
    this.bios = new BIOS();
    this.gte = new GTE();
    this.timers = new Timers(this.intc);
    this.dma = new DMA(this.mmu, this.intc);
    this.gpu = new GPU(this.intc);
    this.cdrom = new CDROM(this.intc);
    this.spu = new SPU();
    this.sio = new SIO(this.intc);
    this.cpu = new CPU(this.mmu);

    // wiring
    this.mmu.intc = this.intc;
    this.mmu.timers = this.timers;
    this.mmu.dma = this.dma;
    this.mmu.gpu = this.gpu;
    this.mmu.cdrom = this.cdrom;
    this.mmu.spu = this.spu;
    this.mmu.sio = this.sio;
    this.dma.gpu = this.gpu;
    this.dma.cdrom = this.cdrom;
    this.dma.spu = this.spu;
    this.cpu.intc = this.intc;
    this.cpu.bios = this.bios;
    this.cpu.gte = this.gte;

    this.cyclesPerFrame = CYCLES_PER_FRAME;
    this.frameCycles = 0;
    this.frameReady = false;
  }

  // One scheduler tick: run one CPU instruction, advance the peripherals, and
  // fire VBLANK at the end of each frame. This is the single place time moves
  // forward, so devices stay in lockstep with the CPU.
  step() {
    this.cpu.step();
    this.timers?.step(1);
    this.cdrom?.step(1);
    this.sio?.step(1);
    this.dma?.step(1);

    if (++this.frameCycles >= this.cyclesPerFrame) {
      this.frameCycles -= this.cyclesPerFrame;
      this.intc.raise(IRQ.VBLANK);
      this.gpu?.enterVBlank();
      this.timers?.onVBlank();
      this.frameReady = true;
    }
  }

  // Run n instructions with peripherals stepped in chunks — the fast path.
  // Timer/CD delays are thousands of cycles, so 32-instruction granularity is
  // far finer than anything they can observe, and it removes two calls per
  // instruction from the hot loop.
  run(n) {
    const cpu = this.cpu, timers = this.timers, cdrom = this.cdrom, sio = this.sio;
    let left = n;
    while (left > 0) {
      const chunk = left < 32 ? left : 32;
      for (let i = 0; i < chunk; i++) cpu.step();
      timers.step(chunk);
      cdrom.step(chunk);
      sio.step(chunk);
      this.dma.step(chunk);
      this.frameCycles += chunk;
      if (this.frameCycles >= this.cyclesPerFrame) {
        this.frameCycles -= this.cyclesPerFrame;
        this.intc.raise(IRQ.VBLANK);
        this.gpu?.enterVBlank();
        this.timers?.onVBlank();
        this.frameReady = true;
      }
      left -= chunk;
    }
  }

  // Run until the next frame boundary; returns the GPU framebuffer.
  runFrame() {
    this.frameReady = false;
    let guard = 0;
    while (!this.frameReady && guard++ < 5000) this.run(4096);
    return this.gpu ? this.gpu.getRGBA() : null;
  }

  // Install a real BIOS ROM (your own dump). We keep the HLE hook ON: it only
  // fires while the kernel's A0/B0/C0 dispatcher slots are still empty (the early
  // bootstrap), then automatically steps aside so the genuine kernel runs. This
  // is what carries the real BIOS past its cold-boot chicken-and-egg.
  loadBios(bytes) {
    this.mmu.loadBios(bytes);
    this.bios.loadRom(bytes);
    this.bios.hleEnabled = true;
  }

  // Insert a disc (a Disc from src/disc.js). The CD-ROM controller reports it to
  // the BIOS, which spins it up, identifies it, and (eventually) boots it.
  loadDisc(disc) { this.cdrom.setDisc(disc); }

  // Press/release a controller button (see PAD masks in src/sio.js).
  setButton(mask, pressed) { this.sio.setButton(mask, pressed); }

}
