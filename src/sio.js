// sio.js — SIO0: controllers and memory cards.
//
// The controller port is a tiny synchronous serial bus: the CPU sends a byte and
// simultaneously receives one back. Reading a digital pad is a fixed handshake:
//
//   TX 0x01 -> RX 0xFF   (address the controller)
//   TX 0x42 -> RX 0x41   (read command; 0x41 = digital pad id)
//   TX 0x00 -> RX 0x5A   (id tail marker)
//   TX 0x00 -> RX buttonsLo
//   TX 0x00 -> RX buttonsHi
//
// Buttons are active-LOW (a 0 bit means pressed). After each exchange the pad
// pulses /ACK, which raises the controller interrupt — games wait on that.
//
// We implement one digital pad on port 1 and report "no device" for the memory
// card, which is enough for a game to detect its controller.

import { IRQ } from './interrupts.js';

// button bit masks (active low); exposed so a front-end can press them
export const PAD = {
  select: 1 << 0, l3: 1 << 1, r3: 1 << 2, start: 1 << 3,
  up: 1 << 4, right: 1 << 5, down: 1 << 6, left: 1 << 7,
  l2: 1 << 8, r2: 1 << 9, l1: 1 << 10, r1: 1 << 11,
  triangle: 1 << 12, circle: 1 << 13, cross: 1 << 14, square: 1 << 15,
};

export class SIO {
  constructor(intc) {
    this.intc = intc;
    this.rx = [];
    this.mode = 0; this.ctrl = 0; this.baud = 0;
    this.seq = 0; this.device = 0;   // 0=none 1=pad
    this.buttons = 0xffff;           // all released
    this.ack = false;
    // A real pad pulses /ACK ~100+ cycles AFTER each byte, and the pulse itself
    // lasts only a few microseconds before the line releases. Both halves
    // matter: an instant ACK gets cleared by the library's own IRQ-ack step,
    // and a latched (never-releasing) level breaks libraries that edge-detect
    // the pulse on the next byte. So: delay, assert, then auto-release.
    this.ackDelay = 0;
    this.ackRelease = 0;
  }

  // called from the machine scheduler with elapsed CPU cycles
  step(cycles) {
    if (this.ackDelay > 0) {
      this.ackDelay -= cycles;
      if (this.ackDelay <= 0) {
        this.ackDelay = 0;
        this.ack = true;           // /ACK goes active...
        this.ackRelease = 96;      // ...and releases on its own shortly after
        this.intc.raise(IRQ.CONTROLLER);
      }
    } else if (this.ackRelease > 0) {
      this.ackRelease -= cycles;
      if (this.ackRelease <= 0) { this.ackRelease = 0; this.ack = false; }
    }
  }

  load(addr, _size) {
    switch (addr & 0xf) {
      case 0x0: return this.rx.length ? this.rx.shift() : 0xff;   // RX data
      case 0x4: {                                                 // JOY_STAT
        let s = 0x5;                                              // TX ready + TX empty
        if (this.rx.length) s |= 0x2;                            // RX FIFO not empty
        if (this.ack) s |= 0x80;                                 // /ACK level
        return s;
      }
      case 0x8: return this.mode;
      case 0xa: return this.ctrl;
      case 0xe: return this.baud;
      default: return 0;
    }
  }

  store(addr, _size, v) {
    switch (addr & 0xf) {
      case 0x0: this.exchange(v & 0xff); break;                  // TX data
      case 0x8: this.mode = v & 0xffff; break;
      case 0xa:
        this.ctrl = v & 0xffff;
        if (v & 0x10) this.ack = false;                          // acknowledge IRQ
        if (v & 0x40) this.reset();                              // reset
        if (!(v & 0x02)) { this.seq = 0; this.device = 0; }      // deselect
        break;
      case 0xe: this.baud = v & 0xffff; break;
    }
  }

  reset() { this.rx = []; this.seq = 0; this.device = 0; this.ack = false; }

  exchange(tx) {
    let resp = 0xff;
    if (this.seq === 0) {
      if (tx === 0x01) { this.device = 1; this.seq = 1; }        // controller
      else this.device = 0;                                     // 0x81 = memory card -> absent
    } else if (this.device === 1) {
      switch (this.seq) {
        // 0x42 = read; 0x43 = config probe — a digital pad answers both alike
        case 1: if (tx === 0x42 || tx === 0x43) { resp = 0x41; this.seq = 2; } else this.seq = 0; break;
        case 2: resp = 0x5a; this.seq = 3; break;
        case 3: resp = this.buttons & 0xff; this.seq = 4; break;
        case 4: resp = (this.buttons >> 8) & 0xff; this.seq = 0; break;
      }
    }
    this.rx.push(resp);
    if (this.device !== 0) this.ackDelay = 300;   // /ACK arrives ~300 cycles later
  }

  setButton(mask, pressed) { if (pressed) this.buttons &= ~mask; else this.buttons |= mask; }
}
