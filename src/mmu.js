// mmu.js — the memory bus.
//
// This is the PS1's equivalent of the Game Boy's MMU, but bigger: a 32-bit
// address space with several mirrors of the same physical memory. Every CPU
// read/write comes through here and is routed to RAM, the scratchpad, the BIOS
// ROM, or a hardware register (I/O).
//
// The one new idea versus the Game Boy is **segments**. The CPU issues 32-bit
// *virtual* addresses, but the top 3 bits just select a "view" of the same
// low physical memory:
//
//   KUSEG  0x00000000..0x7FFFFFFF  cached, user     -> physical = addr
//   KSEG0  0x80000000..0x9FFFFFFF  cached, kernel   -> physical = addr & 0x1FFFFFFF
//   KSEG1  0xA0000000..0xBFFFFFFF  UNcached, kernel -> physical = addr & 0x1FFFFFFF
//   KSEG2  0xC0000000..0xFFFFFFFF  kernel (cache control only)
//
// So 0x00000000, 0x80000000 and 0xA0000000 all point at the same first byte of
// RAM. We collapse that with a per-region AND mask, then dispatch on the
// physical address.

// AND mask applied based on the top 3 bits of the address (addr >>> 29).
// KUSEG is identity; KSEG0 clears the top bit; KSEG1 clears the top 3 bits.
const REGION_MASK = [
  0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, // KUSEG (identity)
  0x7fffffff,                                     // KSEG0
  0x1fffffff,                                     // KSEG1
  0xffffffff, 0xffffffff,                         // KSEG2
];

export const RAM_SIZE = 2 * 1024 * 1024;   // 2 MB
export const BIOS_SIZE = 512 * 1024;       // 512 KB
export const SCRATCH_SIZE = 1024;          // 1 KB (the D-cache used as fast RAM)

export class MMU {
  constructor() {
    this.ram = new Uint8Array(RAM_SIZE);
    this.scratch = new Uint8Array(SCRATCH_SIZE);
    this.bios = new Uint8Array(BIOS_SIZE);      // zero-filled until a BIOS is loaded
    this.ramView = new DataView(this.ram.buffer);
    this.scratchView = new DataView(this.scratch.buffer);
    this.biosView = new DataView(this.bios.buffer);
    // word/halfword views for the aligned fast path (most accesses)
    this.ramW32 = new Uint32Array(this.ram.buffer);
    this.ramW16 = new Uint16Array(this.ram.buffer);

    // Devices — wired up by psx.js. Null-safe: unwired I/O reads 0, writes vanish.
    this.intc = null;    // interrupt controller (I_STAT / I_MASK)
    this.dma = null;     // DMA controller
    this.gpu = null;     // GPU (GP0/GP1)
    this.timers = null;  // 3 root counters
    this.spu = null;     // sound
    this.cdrom = null;   // CD-ROM
    this.sio = null;     // controllers / memory cards

    this.log = null;     // optional: fn(msg) for unhandled-I/O tracing
  }

  loadBios(bytes) {
    if (bytes.length !== BIOS_SIZE) {
      throw new Error(`BIOS must be exactly ${BIOS_SIZE} bytes, got ${bytes.length}`);
    }
    this.bios.set(bytes);
  }

  // Collapse a virtual address to its physical address.
  mask(addr) {
    return (addr & REGION_MASK[addr >>> 29]) >>> 0;
  }

  // ---- reads -------------------------------------------------------------

  load32(addr) {
    const p = this.mask(addr);
    if (p < 0x00800000) {
      if ((p & 3) === 0) return this.ramW32[(p & (RAM_SIZE - 1)) >>> 2];
      return this.ramView.getUint32(p & (RAM_SIZE - 1), true);
    }
    if (p >= 0x1fc00000 && p < 0x1fc80000) return this.biosView.getUint32(p - 0x1fc00000, true);
    if (p >= 0x1f800000 && p < 0x1f800400) return this.scratchView.getUint32(p - 0x1f800000, true);
    if (p >= 0x1f801000 && p < 0x1f803000) return this.loadIO(p, 32) >>> 0;
    if (p >= 0x1f000000 && p < 0x1f800000) return 0xffffffff; // expansion 1 (open bus)
    return this.unhandledRead(p, 32);
  }

  load16(addr) {
    const p = this.mask(addr);
    if (p < 0x00800000) {
      if ((p & 1) === 0) return this.ramW16[(p & (RAM_SIZE - 1)) >>> 1];
      return this.ramView.getUint16(p & (RAM_SIZE - 1), true);
    }
    if (p >= 0x1fc00000 && p < 0x1fc80000) return this.biosView.getUint16(p - 0x1fc00000, true);
    if (p >= 0x1f800000 && p < 0x1f800400) return this.scratchView.getUint16(p - 0x1f800000, true);
    if (p >= 0x1f801000 && p < 0x1f803000) return this.loadIO(p, 16) & 0xffff;
    if (p >= 0x1f000000 && p < 0x1f800000) return 0xffff;
    return this.unhandledRead(p, 16);
  }

  load8(addr) {
    const p = this.mask(addr);
    if (p < 0x00800000) return this.ram[p & (RAM_SIZE - 1)];
    if (p >= 0x1fc00000 && p < 0x1fc80000) return this.bios[p - 0x1fc00000];
    if (p >= 0x1f800000 && p < 0x1f800400) return this.scratch[p - 0x1f800000];
    if (p >= 0x1f801000 && p < 0x1f803000) return this.loadIO(p, 8) & 0xff;
    if (p >= 0x1f000000 && p < 0x1f800000) return 0xff;
    return this.unhandledRead(p, 8);
  }

  // ---- writes ------------------------------------------------------------

  store32(addr, v) {
    const p = this.mask(addr);
    if (p < 0x00800000) {
      if ((p & 3) === 0) { this.ramW32[(p & (RAM_SIZE - 1)) >>> 2] = v >>> 0; return; }
      this.ramView.setUint32(p & (RAM_SIZE - 1), v >>> 0, true); return;
    }
    if (p >= 0x1f800000 && p < 0x1f800400) { this.scratchView.setUint32(p - 0x1f800000, v >>> 0, true); return; }
    if (p >= 0x1f801000 && p < 0x1f803000) { this.storeIO(p, 32, v >>> 0); return; }
    if (p >= 0x1fc00000 && p < 0x1fc80000) return;              // BIOS is read-only
    if (p === 0xfffe0130) { this.cacheControl = v >>> 0; return; } // cache control reg
    this.unhandledWrite(p, 32, v);
  }

  store16(addr, v) {
    const p = this.mask(addr);
    if (p < 0x00800000) {
      if ((p & 1) === 0) { this.ramW16[(p & (RAM_SIZE - 1)) >>> 1] = v & 0xffff; return; }
      this.ramView.setUint16(p & (RAM_SIZE - 1), v & 0xffff, true); return;
    }
    if (p >= 0x1f800000 && p < 0x1f800400) { this.scratchView.setUint16(p - 0x1f800000, v & 0xffff, true); return; }
    if (p >= 0x1f801000 && p < 0x1f803000) { this.storeIO(p, 16, v & 0xffff); return; }
    if (p >= 0x1fc00000 && p < 0x1fc80000) return;
    this.unhandledWrite(p, 16, v);
  }

  store8(addr, v) {
    const p = this.mask(addr);
    if (p < 0x00800000) { this.ram[p & (RAM_SIZE - 1)] = v & 0xff; return; }
    if (p >= 0x1f800000 && p < 0x1f800400) { this.scratch[p - 0x1f800000] = v & 0xff; return; }
    if (p >= 0x1f801000 && p < 0x1f803000) { this.storeIO(p, 8, v & 0xff); return; }
    if (p >= 0x1f000000 && p < 0x1f800000) return;             // expansion 1
    if (p >= 0x1fc00000 && p < 0x1fc80000) return;
    this.unhandledWrite(p, 8, v);
  }

  // ---- I/O register dispatch --------------------------------------------
  //
  // 0x1F801000..0x1F801FFF is the hardware-register window. We route by
  // sub-range to the owning device; unwired devices read 0 and swallow writes
  // so the CPU keeps running while a subsystem is still a stub.

  loadIO(p, size) {
    // Memory-control + RAM_SIZE + cache config: harmless, read back stored value.
    if (p >= 0x1f801000 && p <= 0x1f801023) return this.memControl?.[(p - 0x1f801000) >> 2] ?? 0;
    if (p === 0x1f801060) return this.ramSize ?? 0x00000b88;

    if (p === 0x1f801070) return this.intc ? this.intc.stat : 0;
    if (p === 0x1f801074) return this.intc ? this.intc.mask : 0;

    if (p >= 0x1f801080 && p <= 0x1f8010ff) return this.dma ? this.dma.load(p, size) : 0;
    if (p >= 0x1f801100 && p <= 0x1f80112f) return this.timers ? this.timers.load(p, size) : 0;

    if (p === 0x1f801810) return this.gpu ? this.gpu.readGP0() : 0;
    if (p === 0x1f801814) return this.gpu ? this.gpu.readGP1() : 0x14802000; // GPUSTAT "ready" default

    if (p >= 0x1f801800 && p <= 0x1f801803) return this.cdrom ? this.cdrom.load(p, size) : 0;
    if (p >= 0x1f801c00 && p <= 0x1f801fff) return this.spu ? this.spu.load(p, size) : 0;
    if (p >= 0x1f801040 && p <= 0x1f80104f) return this.sio ? this.sio.load(p, size) : 0xffff;

    return this.unhandledRead(p, size);
  }

  storeIO(p, size, v) {
    if (p >= 0x1f801000 && p <= 0x1f801023) { (this.memControl ??= new Uint32Array(9))[(p - 0x1f801000) >> 2] = v; return; }
    if (p === 0x1f801060) { this.ramSize = v; return; }

    if (p === 0x1f801070) { if (this.intc) this.intc.writeStat(v); return; }
    if (p === 0x1f801074) { if (this.intc) this.intc.writeMask(v); return; }

    if (p >= 0x1f801080 && p <= 0x1f8010ff) { if (this.dma) this.dma.store(p, size, v); return; }
    if (p >= 0x1f801100 && p <= 0x1f80112f) { if (this.timers) this.timers.store(p, size, v); return; }

    if (p === 0x1f801810) { if (this.gpu) this.gpu.writeGP0(v); return; }
    if (p === 0x1f801814) { if (this.gpu) this.gpu.writeGP1(v); return; }

    if (p >= 0x1f801800 && p <= 0x1f801803) { if (this.cdrom) this.cdrom.store(p, size, v); return; }
    if (p >= 0x1f801c00 && p <= 0x1f801fff) { if (this.spu) this.spu.store(p, size, v); return; }
    if (p >= 0x1f801040 && p <= 0x1f80104f) { if (this.sio) this.sio.store(p, size, v); return; }

    this.unhandledWrite(p, size, v);
  }

  unhandledRead(p, size) {
    if (this.log) this.log(`unhandled ${size}-bit read @ 0x${(p >>> 0).toString(16)}`);
    return 0;
  }

  unhandledWrite(p, size, v) {
    if (this.log) this.log(`unhandled ${size}-bit write @ 0x${(p >>> 0).toString(16)} = 0x${(v >>> 0).toString(16)}`);
  }
}
