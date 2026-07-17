// dma.js - the DMA controller (Direct Memory Access).
//
// DMA is a copy engine that moves blocks of memory between RAM and a device
// without the CPU shuffling each word. The Game Boy had exactly one, hard-wired
// job (OAM DMA). The PS1 has seven general channels:
//
//   0 MDECin   1 MDECout   2 GPU   3 CD-ROM   4 SPU   5 PIO   6 OTC
//
// Each channel has three registers: MADR (the RAM address), BCR (how much), and
// CHCR (control: direction, address step, sync mode, and the start bit). Writing
// CHCR with the start bit set kicks off the transfer, which we run to completion
// immediately (the CPU is paused on real hardware anyway).
//
// Three "sync modes" cover every use:
//   0 burst        - move BCR words in one go (CD-ROM, SPU, and the OTC channel)
//   1 block        - move (blocksize x blockcount) words (VRAM/MDEC image data)
//   2 linked-list  - walk a chain of GPU command packets in RAM (the big one:
//                    this is how games hand a whole frame's draw list to the GPU)
//
// Channel 6, "OTC" (ordering table clear), is special: it doesn't touch a device
// at all, it writes an empty linked list backwards through RAM for the GPU list
// to be built into.

import { IRQ } from './interrupts.js';

export class DMA {
  constructor(mmu, intc) {
    this.mmu = mmu;
    this.intc = intc;
    this.gpu = null;   // channel 2
    this.cdrom = null; // channel 3
    this.spu = null;   // channel 4

    this.madr = new Uint32Array(7);
    this.bcr = new Uint32Array(7);
    this.chcr = new Uint32Array(7);
    this.dpcr = 0x07654321; // per-channel priority + enable (power-on default)
    this.dicr = 0;
    this.irqLine = false;

    // deferred linked-list transfer state (see runChannel/step)
    this.listCh = -1;
    this.listDelay = 0;
  }

  load(addr, _size) {
    const off = addr & 0xff;
    if (off === 0xf0) return this.dpcr >>> 0;
    if (off === 0xf4) return this.readDicr() >>> 0;
    const ch = (off - 0x80) >> 4;
    switch (off & 0xf) {
      case 0x0: return this.madr[ch] >>> 0;
      case 0x4: return this.bcr[ch] >>> 0;
      case 0x8: return this.chcr[ch] >>> 0;
      default: return 0;
    }
  }

  store(addr, _size, v) {
    const off = addr & 0xff;
    if (off === 0xf0) { this.dpcr = v >>> 0; return; }
    if (off === 0xf4) { this.writeDicr(v >>> 0); return; }
    const ch = (off - 0x80) >> 4;
    switch (off & 0xf) {
      case 0x0: this.madr[ch] = v & 0xffffff; break;
      case 0x4: this.bcr[ch] = v >>> 0; break;
      case 0x8: this.chcr[ch] = v >>> 0; this.maybeStart(ch); break;
    }
  }

  channelEnabled(ch) { return ((this.dpcr >> (ch * 4 + 3)) & 1) !== 0; }

  maybeStart(ch) {
    const chcr = this.chcr[ch];
    const start = (chcr >> 24) & 1;      // busy/enable
    const sync = (chcr >> 9) & 3;
    const trigger = (chcr >> 28) & 1;    // manual trigger (only meaningful in burst mode)
    if (!start) return;
    if (sync === 0 && !trigger) return;  // burst mode waits for the trigger bit
    if (!this.channelEnabled(ch)) return;
    this.runChannel(ch);
  }

  runChannel(ch) {
    const chcr = this.chcr[ch];
    const sync = (chcr >> 9) & 3;

    if (ch === 6) this.runOTC();
    else if (sync === 2) {
      // Linked-list (GPU) timing: on hardware the DMA owns the bus, so the walk
      // is effectively atomic w.r.t. the CPU - but it starts a moment after the
      // kick, and games running from I-cache can finish writing the last
      // packets in that window. So: hold the channel busy for a short grace
      // period, then perform the whole walk atomically. (A cycle-paced walk
      // with a free-running CPU is WORSE than instant: the game laps the
      // walker and relinks the live list under it.)
      // Window size: heavy frames (animation-loop wraps recompute deltas) can
      // still be writing the last character's packets tens of thousands of
      // cycles after the kick. ~49k cycles ≈ 1.5 ms ≈ 9% of a frame - long
      // enough for stragglers, far below the next frame's buffer reuse.
      this.listCh = ch;
      this.listDelay = 49152;
      return; // busy bit stays set until the deferred walk completes in step()
    }
    else this.runBlock(ch, sync);

    // done: clear the busy + trigger bits and flag the interrupt
    this.chcr[ch] &= ~((1 << 24) | (1 << 28));
    this.finishIrq(ch);
  }

  // complete a deferred linked-list transfer; called from the scheduler
  step(cycles) {
    if (this.listCh === undefined || this.listCh < 0) return;
    this.listDelay -= cycles;
    if (this.listDelay > 0) return;

    const ch = this.listCh;
    this.listCh = -1;
    let addr = this.madr[ch] & 0x1ffffc;
    let guard = 0;
    while (guard++ < 0x100000) {
      const header = this.mmu.load32(addr);
      let count = header >>> 24;
      let a = addr;
      while (count-- > 0) {
        a = (a + 4) & 0x1ffffc;
        this.deviceWrite(ch, this.mmu.load32(a));
      }
      if (header & 0x800000) break;      // low 24 bits with bit23 set = end marker
      addr = header & 0x1ffffc;
    }
    this.madr[ch] = 0xffffff;
    this.chcr[ch] &= ~((1 << 24) | (1 << 28));
    this.finishIrq(ch);
  }

  // Ordering-table clear: write a backwards-linked empty list into RAM.
  runOTC() {
    let addr = this.madr[6] & 0x1ffffc;
    let count = this.bcr[6] & 0xffff;
    if (count === 0) count = 0x10000;
    for (let i = 0; i < count; i++) {
      const val = (i === count - 1) ? 0xffffff : (addr - 4) & 0xffffff;
      this.mmu.store32(addr, val);
      addr = (addr - 4) & 0x1ffffc;
    }
  }

  // Burst / block: move a flat run of words to or from a device.
  runBlock(ch, sync) {
    const chcr = this.chcr[ch];
    const toRam = (chcr & 1) === 0;      // bit0: 0 = device -> RAM
    const step = (chcr & 2) ? -4 : 4;    // bit1: address step direction
    let addr = this.madr[ch] & 0x1ffffc;

    let words;
    if (sync === 0) words = (this.bcr[ch] & 0xffff) || 0x10000;
    else words = (this.bcr[ch] & 0xffff) * (this.bcr[ch] >>> 16); // block size x count

    for (let i = 0; i < words; i++) {
      if (toRam) this.mmu.store32(addr, this.deviceRead(ch));
      else this.deviceWrite(ch, this.mmu.load32(addr));
      addr = (addr + step) & 0x1ffffc;
    }
    this.madr[ch] = addr;
  }

  deviceWrite(ch, word) {
    if (ch === 2 && this.gpu) this.gpu.writeGP0(word);
    else if (ch === 4 && this.spu) this.spu.dmaWrite(word);
    // MDECin (0) etc. - added with those devices
  }
  deviceRead(ch) {
    if (ch === 2 && this.gpu) return this.gpu.readGP0();
    if (ch === 3 && this.cdrom) return this.cdrom.dmaRead();
    if (ch === 4 && this.spu) return this.spu.dmaRead();
    return 0;
  }

  // ---- DMA interrupt register (DICR) ------------------------------------
  readDicr() {
    const force = (this.dicr >> 15) & 1;
    const enable = (this.dicr >> 16) & 0x7f;
    const flags = (this.dicr >> 24) & 0x7f;
    const master = (this.dicr >> 23) & 1;
    const irq = force || (master && (enable & flags) !== 0);
    return ((this.dicr & 0x00ff803f) | (flags << 24) | (irq << 31)) >>> 0;
  }

  writeDicr(v) {
    const oldFlags = (this.dicr >> 24) & 0x7f;
    const ack = (v >> 24) & 0x7f;          // writing 1 to a flag clears it
    const newFlags = oldFlags & ~ack;
    this.dicr = ((v & 0x00ff803f) | (newFlags << 24)) >>> 0;
    this.updateIrq();
  }

  finishIrq(ch) {
    const enable = (this.dicr >> 16) & 0x7f;
    if ((enable >> ch) & 1) {
      this.dicr |= (1 << (24 + ch)); // raise this channel's flag
    }
    this.updateIrq();
  }

  updateIrq() {
    const irq = (this.readDicr() >>> 31) & 1;
    if (irq && !this.irqLine) this.intc.raise(IRQ.DMA); // 0 -> 1 edge
    this.irqLine = !!irq;
  }
}
