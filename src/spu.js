// spu.js - the Sound Processing Unit, with real voice synthesis.
//
// The SPU is a 24-voice sampler with 512 KB of its own sound RAM. A game
// uploads compressed samples (SPU-ADPCM), then plays notes by pointing a voice
// at a sample, setting its pitch and volume, and "keying it on". Each voice:
//
//   sound RAM --> ADPCM decoder --> pitch stepper --> ADSR envelope --> L/R mix
//
// - ADPCM: 16-byte blocks; each holds 28 samples as 4-bit deltas plus a filter
//   that predicts from the previous two samples. Flag bits mark loop points.
// - Pitch: 0x1000 = 44100 Hz; the counter's fraction interpolates samples.
// - ADSR: a hardware envelope (Attack/Decay/Sustain/Release) so notes swell and
//   fade without CPU work. We implement the documented rate formula.
//
// Mixing is pulled on demand: the front-end (Web Audio, or a test) calls
// `mix(left, right)` and voices advance by the samples produced. Reverb and
// noise/FM modes are not implemented (registers are stored, effects skipped).

// ADPCM predictor coefficients (filter 0..4)
const F0 = [0, 60, 115, 98, 122];
const F1 = [0, 0, -52, -55, -60];

const clampS16 = (v) => (v < -32768 ? -32768 : v > 32767 ? 32767 : v);

class Voice {
  constructor() {
    this.volL = 0; this.volR = 0;
    this.pitch = 0x1000;
    this.start = 0;        // byte address in sound RAM
    this.repeat = 0;
    this.adsr1 = 0; this.adsr2 = 0;

    this.cur = 0;          // current block address
    this.on = false;
    this.buf = new Int16Array(28);
    this.bufIdx = 28;
    this.prev1 = 0; this.prev2 = 0;
    this.counter = 0;      // 12-bit pitch fraction
    this.last = 0;         // previous sample (for interpolation)

    this.phase = 'off';    // off | attack | decay | sustain | release
    this.level = 0;        // 0..0x7fff
    this.envCounter = 0;
  }
}

export class SPU {
  constructor() {
    this.ram = new Uint8Array(512 * 1024);
    this.regs = new Uint16Array(0x100);   // raw readback for registers we only store
    this.voices = Array.from({ length: 24 }, () => new Voice());

    this.mainVolL = 0x3fff; this.mainVolR = 0x3fff;
    this.control = 0;      // SPUCNT
    this.transferAddr = 0;
    this.endx = 0;         // per-voice "reached end" bits
    this.konReg = 0; this.koffReg = 0;
  }

  // ---- register interface (16-bit; 32-bit accesses are split) -------------
  load(addr, size) {
    if (size === 32) return (this.load(addr, 16) | (this.load(addr + 2, 16) << 16)) >>> 0;
    const off = (addr - 0x1f801c00) & 0x3ff;
    if (off < 0x180) {                       // voice registers
      const v = this.voices[off >> 4];
      switch (off & 0xf) {
        case 0x0: return this.regs[off >> 1];
        case 0x2: return this.regs[off >> 1];
        case 0x4: return v.pitch;
        case 0x6: return (v.start >> 3) & 0xffff;
        case 0x8: return v.adsr1;
        case 0xa: return v.adsr2;
        case 0xc: return v.level & 0x7fff;   // current ADSR volume
        case 0xe: return (v.repeat >> 3) & 0xffff;
        default: return 0;
      }
    }
    switch (off) {
      case 0x188: return this.konReg & 0xffff;
      case 0x18a: return (this.konReg >> 16) & 0xff;
      case 0x18c: return this.koffReg & 0xffff;
      case 0x18e: return (this.koffReg >> 16) & 0xff;
      case 0x19c: return this.endx & 0xffff;
      case 0x19e: return (this.endx >> 16) & 0xff;
      case 0x1a6: return (this.transferAddr >> 3) & 0xffff;
      case 0x1aa: return this.control;
      case 0x1ae: return this.control & 0x003f; // SPUSTAT mirrors SPUCNT mode; never busy
      default: return this.regs[off >> 1];
    }
  }

  store(addr, size, v) {
    if (size === 32) { this.store(addr, 16, v & 0xffff); this.store(addr + 2, 16, (v >>> 16) & 0xffff); return; }
    v &= 0xffff;
    const off = (addr - 0x1f801c00) & 0x3ff;
    this.regs[off >> 1] = v;
    if (off < 0x180) {                       // voice registers
      const vo = this.voices[off >> 4];
      switch (off & 0xf) {
        case 0x0: vo.volL = volumeOf(v); break;
        case 0x2: vo.volR = volumeOf(v); break;
        case 0x4: vo.pitch = v; break;
        case 0x6: vo.start = (v << 3) & 0x7ffff; break;
        case 0x8: vo.adsr1 = v; break;
        case 0xa: vo.adsr2 = v; break;
        case 0xc: vo.level = v & 0x7fff; break;
        case 0xe: vo.repeat = (v << 3) & 0x7ffff; break;
      }
      return;
    }
    switch (off) {
      case 0x180: this.mainVolL = volumeOf(v); break;
      case 0x182: this.mainVolR = volumeOf(v); break;
      case 0x188: this.keyOn(v); this.konReg = (this.konReg & 0xff0000) | v; break;
      case 0x18a: this.keyOn((v & 0xff) << 16); this.konReg = (this.konReg & 0xffff) | ((v & 0xff) << 16); break;
      case 0x18c: this.keyOff(v); this.koffReg = (this.koffReg & 0xff0000) | v; break;
      case 0x18e: this.keyOff((v & 0xff) << 16); this.koffReg = (this.koffReg & 0xffff) | ((v & 0xff) << 16); break;
      case 0x1a6: this.transferAddr = (v << 3) & 0x7ffff; break;
      case 0x1a8: this.pushRam(v); break;    // manual transfer FIFO
      case 0x1aa: this.control = v; break;
      default: break;                        // reverb config, noise/FM, CD vol: stored only
    }
  }

  pushRam(halfword) {
    this.ram[this.transferAddr] = halfword & 0xff;
    this.ram[(this.transferAddr + 1) & 0x7ffff] = (halfword >> 8) & 0xff;
    this.transferAddr = (this.transferAddr + 2) & 0x7ffff;
  }

  // DMA channel 4 (RAM -> sound RAM)
  dmaWrite(word) { this.pushRam(word & 0xffff); this.pushRam((word >>> 16) & 0xffff); }
  dmaRead() { return 0; }

  // ---- key on / key off ----------------------------------------------------
  keyOn(bits) {
    for (let n = 0; n < 24; n++) {
      if (!(bits & (1 << n))) continue;
      const v = this.voices[n];
      v.cur = v.start; v.repeat = v.start;
      v.bufIdx = 28; v.prev1 = 0; v.prev2 = 0; v.counter = 0; v.last = 0;
      v.phase = 'attack'; v.level = 0; v.envCounter = 0; v.on = true;
      this.endx &= ~(1 << n);
    }
  }

  keyOff(bits) {
    for (let n = 0; n < 24; n++) if (bits & (1 << n)) this.voices[n].phase = 'release';
  }

  // ---- ADPCM block decode --------------------------------------------------
  decodeBlock(v, n) {
    const a = v.cur & 0x7fff0;              // 16-byte aligned
    const hdr = this.ram[a];
    const flags = this.ram[a + 1];
    const shift = hdr & 0x0f;
    const filter = Math.min(4, (hdr >> 4) & 0x0f);
    const f0 = F0[filter], f1 = F1[filter];
    let p1 = v.prev1, p2 = v.prev2;
    for (let i = 0; i < 14; i++) {
      const byte = this.ram[a + 2 + i];
      for (let nib = 0; nib < 2; nib++) {
        const four = (nib ? byte >> 4 : byte) & 0xf;
        let s = ((four << 28) >> 28) << 12;  // sign-extend 4 bits, scale
        s = (s >> shift) + (((p1 * f0 + p2 * f1) + 32) >> 6);
        s = clampS16(s);
        v.buf[i * 2 + nib] = s;
        p2 = p1; p1 = s;
      }
    }
    v.prev1 = p1; v.prev2 = p2;
    v.bufIdx = 0;

    if (flags & 0x4) v.repeat = a;          // loop-start: remember this block
    if (flags & 0x1) {                       // loop-end: jump to the repeat point
      v.cur = v.repeat;
      this.endx |= 1 << n;
      if (!(flags & 0x2)) { v.phase = 'release'; v.level = 0; } // no-repeat: silence
    } else {
      v.cur = (a + 16) & 0x7ffff;
    }
  }

  // ---- ADSR envelope --------------------------------------------------------
  // The documented rate formula: a rate 0..127 turns into (cycles between steps,
  // step size); exponential modes scale the step by the current level.
  envTick(v) {
    let rate, decreasing, exponential, target = -1;
    switch (v.phase) {
      case 'attack':
        rate = (v.adsr1 >> 8) & 0x7f; decreasing = false; exponential = (v.adsr1 & 0x8000) !== 0;
        break;
      case 'decay':
        rate = ((v.adsr1 >> 4) & 0x0f) << 2; decreasing = true; exponential = true;
        target = ((v.adsr1 & 0x0f) + 1) * 0x800;
        break;
      case 'sustain':
        rate = (v.adsr2 >> 6) & 0x7f; decreasing = (v.adsr2 & 0x4000) !== 0; exponential = (v.adsr2 & 0x8000) !== 0;
        break;
      case 'release':
        rate = (v.adsr2 & 0x1f) << 2; decreasing = true; exponential = (v.adsr2 & 0x20) !== 0;
        break;
      default: return;
    }

    let shift = (rate >> 2) - 11;
    let step = decreasing ? -8 + (rate & 3) : 7 - (rate & 3);
    let cycles = 1;
    if (shift > 0) cycles = 1 << Math.min(30, shift); else step *= 1 << -shift;
    if (exponential) {
      if (!decreasing && v.level > 0x6000) cycles <<= 2;
      if (decreasing) step = (step * v.level) >> 15;
    }

    if (++v.envCounter < cycles) return;
    v.envCounter = 0;
    v.level += step;
    if (v.level < 0) v.level = 0;
    if (v.level > 0x7fff) v.level = 0x7fff;

    switch (v.phase) {
      case 'attack': if (v.level >= 0x7fff) v.phase = 'decay'; break;
      case 'decay': if (v.level <= target) { v.level = Math.min(v.level, target); v.phase = 'sustain'; } break;
      case 'release': if (v.level === 0) { v.phase = 'off'; v.on = false; } break;
    }
  }

  // ---- mixing ---------------------------------------------------------------
  // Fill `left`/`right` (Float32Array-like, -1..1). Voices advance as samples
  // are produced; the SPU runs at 44100 Hz.
  mix(left, right) {
    const n = left.length;
    const unmuted = (this.control & 0x4000) !== 0;
    const enabled = (this.control & 0x8000) !== 0;
    for (let i = 0; i < n; i++) {
      let L = 0, R = 0;
      for (let vi = 0; vi < 24; vi++) {
        const v = this.voices[vi];
        if (!v.on) continue;

        // advance the pitch counter (0x1000 = one source sample per output)
        v.counter += Math.min(0x3fff, v.pitch);
        while (v.counter >= 0x1000) {
          v.counter -= 0x1000;
          if (v.bufIdx >= 28) this.decodeBlock(v, vi);
          v.last = v.buf[v.bufIdx++];
        }
        // linear interpolation between the last two source samples
        const cur = v.bufIdx < 28 ? v.buf[v.bufIdx] : v.last;
        const frac = v.counter / 0x1000;
        const raw = v.last + (cur - v.last) * frac;

        this.envTick(v);
        const s = (raw * v.level) / 0x7fff;
        L += (s * v.volL) / 0x4000;
        R += (s * v.volR) / 0x4000;
      }
      if (enabled && unmuted) {
        left[i] = clamp1((L * this.mainVolL) / 0x4000 / 32768);
        right[i] = clamp1((R * this.mainVolR) / 0x4000 / 32768);
      } else {
        left[i] = 0; right[i] = 0;
      }
    }
  }

  // How many voices are currently producing sound (for diagnostics).
  activeVoices() { return this.voices.reduce((s, v) => s + (v.on && v.level > 0 ? 1 : 0), 0); }
}

// volume register: plain mode is a signed 15-bit value (bit15 clear); sweep mode
// (bit15 set) is approximated at half scale.
function volumeOf(v) {
  if (v & 0x8000) return 0x2000;
  return (v << 17) >> 17; // sign-extend 15-bit
}

const clamp1 = (x) => (x < -1 ? -1 : x > 1 ? 1 : x);
