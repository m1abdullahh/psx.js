// cdrom.js - the CD-ROM controller.
//
// This is the most state-machine-y device on the machine. The CPU talks to it
// through four byte-wide registers (0x1F801800..03) whose meaning changes with a
// 2-bit "index". The interaction is asynchronous, like a tiny message protocol:
//
//   1. CPU picks index 0, pushes parameter bytes, then writes a command byte.
//   2. The drive works for a while (we model the delay), then pushes a RESPONSE
//      into a FIFO and raises an interrupt whose "type" (INT1..INT5) says what
//      kind of response it is (INT3 = acknowledge, INT2 = a command completed,
//      INT1 = a data sector is ready, INT5 = error).
//   3. The CPU's interrupt handler reads the flag, drains the response FIFO, and
//      ACKNOWLEDGES by writing the flag bits back - which lets the next queued
//      response through.
//
// Sector data (the actual game bytes) is delivered separately through a data
// FIFO, usually pulled out by DMA channel 3.
//
// TIMING MATTERS HERE more than anywhere else: a real drive delivers one sector
// per 1/75th of a second (1/150th at double speed) - an eternity of CPU time.
// Game CD libraries are written against that rhythm: read a sector, process it,
// pause the drive, all long before the next sector could possibly arrive. If we
// deliver sectors too fast, a stray "data ready" interrupt fires before the
// game's Pause lands - a situation impossible on hardware - and the library
// treats it as a failed read. So sector pacing below uses the real rate.

import { IRQ } from './interrupts.js';
import { Disc } from './disc.js';

// status byte bits
const MOTOR = 0x02, SEEK = 0x40, READ = 0x20, IDERR = 0x08, ERROR = 0x01;

const bcd = (x) => ((x >> 4) & 0xf) * 10 + (x & 0xf);
const toBcd = (x) => (((x / 10) | 0) << 4) | (x % 10);

// One sector at single speed: 33.8688 MHz / 75 sectors per second.
const CYCLES_PER_SECTOR_1X = 451584;

export class CDROM {
  constructor(intc) {
    this.intc = intc;
    this.disc = null;
    this.region = 'SCEA'; // licence region reported by GetID (US BIOS default)

    this.index = 0;
    this.param = [];
    this.response = [];
    this.data = new Uint8Array(0);
    this.dataPtr = 0;

    this.ie = 0;         // interrupt enable (bit n-1 enables INTn)
    this.iflag = 0;      // interrupt flag  (low 3 bits = INT type)
    this.stat = MOTOR;   // base drive status
    this.mode = 0;
    this.sectorSize = 2048;

    this.seekLba = 0;
    this.readLba = 0;
    this.reading = false;
    this.cmdBusy = false;   // a just-issued command hasn't been acknowledged yet

    this.queue = [];        // pending {type, resp, delay}
    this.readDelay = 0;
    this.sectorData = null; // the sector announced by the last INT1
    this.pendingSector = undefined;
    this.bfrd = false;      // "want data" level (latch happens on 0->1 only)
  }

  setDisc(disc) { this.disc = disc; this.stat = MOTOR; }

  // Cycles between delivered sectors: mode bit 7 = double speed.
  sectorCycles() { return (this.mode & 0x80) ? (CYCLES_PER_SECTOR_1X >> 1) : CYCLES_PER_SECTOR_1X; }

  // The status byte games poll: motor on, plus "read in progress" while reading.
  driveStat() { return MOTOR | (this.reading ? READ : 0); }

  // ---- register interface -----------------------------------------------
  load(addr, _size) {
    switch (addr & 3) {
      case 0: return this.statusRegister();
      case 1: return this.response.length ? this.response.shift() : 0;
      case 2: return this.dataPtr < this.data.length ? this.data[this.dataPtr++] : 0;
      case 3: return ((this.index & 1) ? this.iflag : this.ie) | 0xe0;
      default: return 0;
    }
  }

  store(addr, _size, v) {
    v &= 0xff;
    switch (addr & 3) {
      case 0: this.index = v & 3; break;
      case 1: if (this.index === 0) this.command(v); break;
      case 2:
        if (this.index === 0) this.param.push(v);
        else if (this.index === 1) this.ie = v & 0x1f;
        break;
      case 3:
        if (this.index === 0) {
          // "want data" (BFRD): the sector is latched into the data FIFO only on
          // the 0->1 TRANSITION. A redundant set must NOT touch the read pointer
          // - games drain one sector with several partial DMAs (e.g. 12-byte
          // header, then 2048-byte body), re-asserting the bit between them.
          if (v & 0x80) { if (!this.bfrd) { this.bfrd = true; this.fillDataFifo(); } }
          else { this.bfrd = false; this.data = new Uint8Array(0); this.dataPtr = 0; }
        } else if (this.index === 1) {
          this.iflag &= ~(v & 0x1f);                                 // acknowledge
          if (v & 0x40) this.param = [];                             // reset parameter FIFO
        }
        break;
    }
  }

  statusRegister() {
    let s = this.index & 3;
    if (this.param.length === 0) s |= 0x08;              // parameter FIFO empty
    if (this.param.length < 16) s |= 0x10;               // parameter FIFO not full
    if (this.response.length > 0) s |= 0x20;             // response FIFO not empty
    if (this.dataPtr < this.data.length) s |= 0x40;      // data FIFO not empty
    if (this.cmdBusy) s |= 0x80;                         // command being processed
    return s;
  }

  // ---- timed interrupt delivery -----------------------------------------
  enqueue(type, resp, delay = 25000) { this.queue.push({ type, resp: resp.slice(), delay }); }

  step(cycles) {
    // Pace continuous reads at the real drive rate; hold delivery while a prior
    // interrupt is unacknowledged (the controller buffers, it doesn't pile on).
    if (this.reading && this.iflag === 0 && this.queue.length === 0) {
      this.readDelay -= cycles;
      if (this.readDelay <= 0) this.readSectorEvent();
    }
    if (this.queue.length === 0 || this.iflag !== 0) return; // wait for the CPU to ack
    this.queue[0].delay -= cycles;
    if (this.queue[0].delay <= 0) {
      const ev = this.queue.shift();
      this.response = ev.resp.slice();
      this.iflag = ev.type;
      if (ev.type === 3 || ev.type === 5) this.cmdBusy = false;      // command acknowledged
      if (this.ie & (1 << (ev.type - 1))) this.intc.raise(IRQ.CDROM); // enable is a bitmask
    }
  }

  // continuous read: snapshot one sector, signal it, then wait a sector time
  readSectorEvent() {
    if (!this.disc) { this.enqueue(5, [this.driveStat() | ERROR, 0x04]); this.reading = false; return; }
    this.pendingSector = this.readLba;
    this.sectorData = this.disc.readSector(this.readLba).slice(); // copy: reader may reuse its buffer
    this.readLba++;
    this.enqueue(1, [this.driveStat()], 5000);
    this.readDelay = this.sectorCycles();
  }

  fillDataFifo() {
    const raw = this.sectorData;
    if (!raw) return;
    this.data = this.sectorSize === 2340 ? raw.subarray(12, 12 + 2340) : raw.subarray(24, 24 + 2048);
    this.dataPtr = 0;
  }

  dmaRead() { // one 32-bit word to DMA channel 3
    let w = 0;
    for (let i = 0; i < 4; i++) w |= (this.dataPtr < this.data.length ? this.data[this.dataPtr++] : 0) << (i * 8);
    return w >>> 0;
  }

  // ---- command dispatch --------------------------------------------------
  command(cmd) {
    const p = this.param; this.param = [];
    this.cmdBusy = true;
    switch (cmd) {
      case 0x01: this.enqueue(3, [this.driveStat()]); break;                    // GetStat
      case 0x02: // Setloc (amm ass asect, BCD)
        this.seekLba = Disc.msfToLba(bcd(p[0] || 0), bcd(p[1] || 0), bcd(p[2] || 0));
        this.enqueue(3, [this.driveStat()]); break;
      case 0x06: case 0x1b: // ReadN / ReadS
        this.readLba = this.seekLba; this.reading = true;
        this.readDelay = this.sectorCycles();
        this.enqueue(3, [this.driveStat()]); break;                            // ack shows "reading"
      case 0x09: { // Pause: ack while still reading, completion after the stop
        const ackStat = this.driveStat();
        this.reading = false;
        this.enqueue(3, [ackStat]);
        this.enqueue(2, [this.driveStat()], 150000);
        break;
      }
      case 0x0a: // Init
        this.mode = 0; this.sectorSize = 2048; this.reading = false; this.stat = MOTOR;
        this.enqueue(3, [this.driveStat()]); this.enqueue(2, [this.driveStat()], 40000); break;
      case 0x0b: case 0x0c: case 0x0d: this.enqueue(3, [this.driveStat()]); break; // Mute/Demute/Setfilter
      case 0x0e: // Setmode
        this.mode = p[0] || 0; this.sectorSize = (this.mode & 0x20) ? 2340 : 2048;
        this.enqueue(3, [this.driveStat()]); break;
      case 0x15: case 0x16: // SeekL / SeekP
        this.readLba = this.seekLba;
        this.enqueue(3, [this.driveStat() | SEEK]); this.enqueue(2, [this.driveStat()], 40000); break;
      case 0x19: this.test(p); break;                                          // Test
      case 0x1a: // GetID
        this.enqueue(3, [this.driveStat()]); this.enqueueGetId(); break;
      case 0x11: { // GetlocP: track, index, then relative + absolute MSF (BCD)
        const lba = (this.reading ? this.readLba : this.seekLba) + 150;
        const f = lba % 75, s = ((lba / 75) | 0) % 60, m = (lba / 4500) | 0;
        this.enqueue(3, [1, 1, toBcd(m), toBcd(s), toBcd(f), toBcd(m), toBcd(s), toBcd(f)]);
        break;
      }
      default: this.enqueue(3, [this.driveStat()]); break;                      // ack anything else
    }
  }

  test(p) {
    // 0x20 = "get controller BIOS version/date" - a fixed 4-byte reply
    if ((p[0] || 0) === 0x20) this.enqueue(3, [0x94, 0x09, 0x19, 0xc0]);
    else this.enqueue(3, [this.driveStat()]);
  }

  enqueueGetId() {
    if (!this.disc) { this.enqueue(5, [this.driveStat() | ERROR, 0x40], 40000); return; } // no disc
    // licensed data disc: flags=0x00, type=0x20 (mode2), then the region string
    const r = this.region;
    this.enqueue(2, [this.driveStat(), 0x00, 0x20, 0x00, r.charCodeAt(0), r.charCodeAt(1), r.charCodeAt(2), r.charCodeAt(3)], 40000);
  }
}
