//! The Sound Processing Unit, with real voice synthesis. Port of `src/spu.js`.
//!
//! The SPU is a 24-voice sampler with 512 KB of its own sound RAM. A game
//! uploads compressed samples (SPU-ADPCM), then plays notes by pointing a voice
//! at a sample, setting its pitch and volume, and "keying it on". Each voice:
//!
//!   sound RAM --> ADPCM decoder --> pitch stepper --> ADSR envelope --> L/R mix
//!
//! - ADPCM: 16-byte blocks; each holds 28 samples as 4-bit deltas plus a filter
//!   that predicts from the previous two samples. Flag bits mark loop points.
//! - Pitch: 0x1000 = 44100 Hz; the counter's fraction interpolates samples.
//! - ADSR: a hardware envelope (Attack/Decay/Sustain/Release) so notes swell and
//!   fade without CPU work. We implement the documented rate formula.
//!
//! Mixing is pulled on demand: the front-end (Web Audio, or a test) calls
//! `mix(left, right)` and voices advance by the samples produced. Reverb and
//! noise/FM modes are not implemented (registers are stored, effects skipped).

// ADPCM predictor coefficients (filter 0..4)
const F0: [i32; 5] = [0, 60, 115, 98, 122];
const F1: [i32; 5] = [0, 0, -52, -55, -60];

#[inline]
fn clamp_s16(v: i32) -> i32 {
    if v < -32768 {
        -32768
    } else if v > 32767 {
        32767
    } else {
        v
    }
}

#[inline]
fn clamp1(x: f64) -> f64 {
    if x < -1.0 {
        -1.0
    } else if x > 1.0 {
        1.0
    } else {
        x
    }
}

// volume register: plain mode is a signed 15-bit value (bit15 clear); sweep mode
// (bit15 set) is approximated at half scale.
#[inline]
fn volume_of(v: u32) -> i32 {
    if v & 0x8000 != 0 {
        0x2000
    } else {
        ((v as i32) << 17) >> 17 // sign-extend 15-bit
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Off,
    Attack,
    Decay,
    Sustain,
    Release,
}

struct Voice {
    vol_l: i32,
    vol_r: i32,
    pitch: u32,
    start: u32, // byte address in sound RAM
    repeat: u32,
    adsr1: u32,
    adsr2: u32,

    cur: u32, // current block address
    on: bool,
    buf: [i16; 28],
    buf_idx: usize,
    prev1: i32,
    prev2: i32,
    counter: u32, // 12-bit pitch fraction
    last: i32,    // previous sample (for interpolation)

    phase: Phase, // off | attack | decay | sustain | release
    level: i32,   // 0..0x7fff
    env_counter: i32,
}

impl Voice {
    fn new() -> Self {
        Voice {
            vol_l: 0,
            vol_r: 0,
            pitch: 0x1000,
            start: 0,
            repeat: 0,
            adsr1: 0,
            adsr2: 0,
            cur: 0,
            on: false,
            buf: [0; 28],
            buf_idx: 28,
            prev1: 0,
            prev2: 0,
            counter: 0,
            last: 0,
            phase: Phase::Off,
            level: 0,
            env_counter: 0,
        }
    }
}

pub struct Spu {
    ram: Vec<u8>,
    regs: [u16; 0x100], // raw readback for registers we only store
    voices: [Voice; 24],

    main_vol_l: i32,
    main_vol_r: i32,
    control: u32, // SPUCNT
    transfer_addr: u32,
    endx: u32, // per-voice "reached end" bits
    kon_reg: u32,
    koff_reg: u32,
}

impl Default for Spu {
    fn default() -> Self {
        Self::new()
    }
}

impl Spu {
    pub fn new() -> Self {
        Spu {
            ram: vec![0u8; 512 * 1024],
            regs: [0u16; 0x100],
            voices: std::array::from_fn(|_| Voice::new()),
            main_vol_l: 0x3fff,
            main_vol_r: 0x3fff,
            control: 0,
            transfer_addr: 0,
            endx: 0,
            kon_reg: 0,
            koff_reg: 0,
        }
    }

    // ---- register interface (16-bit; 32-bit accesses are split) -------------
    pub fn load(&mut self, addr: u32, size: u32) -> u32 {
        if size == 32 {
            return self.load(addr, 16) | (self.load(addr.wrapping_add(2), 16) << 16);
        }
        let off = addr.wrapping_sub(0x1f80_1c00) & 0x3ff;
        if off < 0x180 {
            // voice registers
            let v = &self.voices[(off >> 4) as usize];
            return match off & 0xf {
                0x0 => self.regs[(off >> 1) as usize] as u32,
                0x2 => self.regs[(off >> 1) as usize] as u32,
                0x4 => v.pitch,
                0x6 => (v.start >> 3) & 0xffff,
                0x8 => v.adsr1,
                0xa => v.adsr2,
                0xc => (v.level as u32) & 0x7fff, // current ADSR volume
                0xe => (v.repeat >> 3) & 0xffff,
                _ => 0,
            };
        }
        match off {
            0x188 => self.kon_reg & 0xffff,
            0x18a => (self.kon_reg >> 16) & 0xff,
            0x18c => self.koff_reg & 0xffff,
            0x18e => (self.koff_reg >> 16) & 0xff,
            0x19c => self.endx & 0xffff,
            0x19e => (self.endx >> 16) & 0xff,
            0x1a6 => (self.transfer_addr >> 3) & 0xffff,
            0x1aa => self.control,
            0x1ae => self.control & 0x003f, // SPUSTAT mirrors SPUCNT mode; never busy
            _ => {
                let idx = (off >> 1) as usize;
                if idx < self.regs.len() {
                    self.regs[idx] as u32
                } else {
                    0
                }
            }
        }
    }

    pub fn store(&mut self, addr: u32, size: u32, v: u32) {
        if size == 32 {
            self.store(addr, 16, v & 0xffff);
            self.store(addr.wrapping_add(2), 16, (v >> 16) & 0xffff);
            return;
        }
        let v = v & 0xffff;
        let off = addr.wrapping_sub(0x1f80_1c00) & 0x3ff;
        let idx = (off >> 1) as usize;
        if idx < self.regs.len() {
            self.regs[idx] = v as u16;
        }
        if off < 0x180 {
            // voice registers
            let i = (off >> 4) as usize;
            let vo = &mut self.voices[i];
            match off & 0xf {
                0x0 => vo.vol_l = volume_of(v),
                0x2 => vo.vol_r = volume_of(v),
                0x4 => vo.pitch = v,
                0x6 => vo.start = (v << 3) & 0x7ffff,
                0x8 => vo.adsr1 = v,
                0xa => vo.adsr2 = v,
                0xc => vo.level = (v & 0x7fff) as i32,
                0xe => vo.repeat = (v << 3) & 0x7ffff,
                _ => {}
            }
            return;
        }
        match off {
            0x180 => self.main_vol_l = volume_of(v),
            0x182 => self.main_vol_r = volume_of(v),
            0x188 => {
                self.key_on(v);
                self.kon_reg = (self.kon_reg & 0xff0000) | v;
            }
            0x18a => {
                self.key_on((v & 0xff) << 16);
                self.kon_reg = (self.kon_reg & 0xffff) | ((v & 0xff) << 16);
            }
            0x18c => {
                self.key_off(v);
                self.koff_reg = (self.koff_reg & 0xff0000) | v;
            }
            0x18e => {
                self.key_off((v & 0xff) << 16);
                self.koff_reg = (self.koff_reg & 0xffff) | ((v & 0xff) << 16);
            }
            0x1a6 => self.transfer_addr = (v << 3) & 0x7ffff,
            0x1a8 => self.push_ram(v), // manual transfer FIFO
            0x1aa => self.control = v,
            _ => {} // reverb config, noise/FM, CD vol: stored only
        }
    }

    fn push_ram(&mut self, halfword: u32) {
        self.ram[self.transfer_addr as usize] = (halfword & 0xff) as u8;
        self.ram[(self.transfer_addr.wrapping_add(1) & 0x7ffff) as usize] = ((halfword >> 8) & 0xff) as u8;
        self.transfer_addr = self.transfer_addr.wrapping_add(2) & 0x7ffff;
    }

    // DMA channel 4 (RAM -> sound RAM)
    pub fn dma_write(&mut self, word: u32) {
        self.push_ram(word & 0xffff);
        self.push_ram((word >> 16) & 0xffff);
    }
    #[inline]
    pub fn dma_read(&mut self) -> u32 {
        0
    }

    // ---- key on / key off ----------------------------------------------------
    fn key_on(&mut self, bits: u32) {
        for n in 0..24 {
            if bits & (1 << n) == 0 {
                continue;
            }
            {
                let v = &mut self.voices[n];
                v.cur = v.start;
                v.repeat = v.start;
                v.buf_idx = 28;
                v.prev1 = 0;
                v.prev2 = 0;
                v.counter = 0;
                v.last = 0;
                v.phase = Phase::Attack;
                v.level = 0;
                v.env_counter = 0;
                v.on = true;
            }
            self.endx &= !(1u32 << n);
        }
    }

    fn key_off(&mut self, bits: u32) {
        for n in 0..24 {
            if bits & (1 << n) != 0 {
                self.voices[n].phase = Phase::Release;
            }
        }
    }

    // ---- ADPCM block decode --------------------------------------------------
    fn decode_block(&mut self, vi: usize) {
        let cur = self.voices[vi].cur;
        let a = (cur & 0x7fff0) as usize; // 16-byte aligned
        let hdr = self.ram[a] as u32;
        let flags = self.ram[a + 1] as u32;
        let shift = hdr & 0x0f;
        let filter = ((hdr >> 4) & 0x0f).min(4) as usize;
        let f0 = F0[filter];
        let f1 = F1[filter];
        let mut p1 = self.voices[vi].prev1;
        let mut p2 = self.voices[vi].prev2;
        let mut buf = [0i16; 28];
        for i in 0..14 {
            let byte = self.ram[a + 2 + i] as i32;
            for nib in 0..2 {
                let four = (if nib != 0 { byte >> 4 } else { byte }) & 0xf;
                let mut s = ((four << 28) >> 28) << 12; // sign-extend 4 bits, scale
                s = (s >> shift) + (((p1 * f0 + p2 * f1) + 32) >> 6);
                s = clamp_s16(s);
                buf[i * 2 + nib] = s as i16;
                p2 = p1;
                p1 = s;
            }
        }

        let repeat_hit;
        {
            let v = &mut self.voices[vi];
            v.buf = buf;
            v.prev1 = p1;
            v.prev2 = p2;
            v.buf_idx = 0;

            if flags & 0x4 != 0 {
                v.repeat = a as u32; // loop-start: remember this block
            }
            if flags & 0x1 != 0 {
                // loop-end: jump to the repeat point
                v.cur = v.repeat;
                if flags & 0x2 == 0 {
                    // no-repeat: silence
                    v.phase = Phase::Release;
                    v.level = 0;
                }
                repeat_hit = true;
            } else {
                v.cur = (a as u32).wrapping_add(16) & 0x7ffff;
                repeat_hit = false;
            }
        }
        if repeat_hit {
            self.endx |= 1 << vi;
        }
    }

    // ---- ADSR envelope --------------------------------------------------------
    // The documented rate formula: a rate 0..127 turns into (cycles between
    // steps, step size); exponential modes scale the step by the current level.
    fn env_tick(&mut self, vi: usize) {
        let v = &mut self.voices[vi];
        let rate: i32;
        let decreasing: bool;
        let exponential: bool;
        let mut target: i32 = -1;
        match v.phase {
            Phase::Attack => {
                rate = ((v.adsr1 >> 8) & 0x7f) as i32;
                decreasing = false;
                exponential = (v.adsr1 & 0x8000) != 0;
            }
            Phase::Decay => {
                rate = (((v.adsr1 >> 4) & 0x0f) << 2) as i32;
                decreasing = true;
                exponential = true;
                target = (((v.adsr1 & 0x0f) + 1) * 0x800) as i32;
            }
            Phase::Sustain => {
                rate = ((v.adsr2 >> 6) & 0x7f) as i32;
                decreasing = (v.adsr2 & 0x4000) != 0;
                exponential = (v.adsr2 & 0x8000) != 0;
            }
            Phase::Release => {
                rate = ((v.adsr2 & 0x1f) << 2) as i32;
                decreasing = true;
                exponential = (v.adsr2 & 0x20) != 0;
            }
            Phase::Off => return,
        }

        let shift = (rate >> 2) - 11;
        let mut step = if decreasing { -8 + (rate & 3) } else { 7 - (rate & 3) };
        let mut cycles: i32 = 1;
        if shift > 0 {
            cycles = 1 << shift.min(30);
        } else {
            step *= 1 << (-shift);
        }
        if exponential {
            if !decreasing && v.level > 0x6000 {
                cycles <<= 2;
            }
            if decreasing {
                step = (step * v.level) >> 15;
            }
        }

        v.env_counter += 1;
        if v.env_counter < cycles {
            return;
        }
        v.env_counter = 0;
        v.level += step;
        if v.level < 0 {
            v.level = 0;
        }
        if v.level > 0x7fff {
            v.level = 0x7fff;
        }

        match v.phase {
            Phase::Attack => {
                if v.level >= 0x7fff {
                    v.phase = Phase::Decay;
                }
            }
            Phase::Decay => {
                if v.level <= target {
                    v.level = v.level.min(target);
                    v.phase = Phase::Sustain;
                }
            }
            Phase::Release => {
                if v.level == 0 {
                    v.phase = Phase::Off;
                    v.on = false;
                }
            }
            _ => {}
        }
    }

    // ---- mixing ---------------------------------------------------------------
    // Fill `left`/`right` (-1..1). Voices advance as samples are produced; the
    // SPU runs at 44100 Hz.
    pub fn mix(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len();
        let unmuted = (self.control & 0x4000) != 0;
        let enabled = (self.control & 0x8000) != 0;
        for i in 0..n {
            let mut l: f64 = 0.0;
            let mut r: f64 = 0.0;
            for vi in 0..24 {
                if !self.voices[vi].on {
                    continue;
                }

                // advance the pitch counter (0x1000 = one source sample per output)
                let pitch = self.voices[vi].pitch.min(0x3fff);
                self.voices[vi].counter = self.voices[vi].counter.wrapping_add(pitch);
                while self.voices[vi].counter >= 0x1000 {
                    self.voices[vi].counter -= 0x1000;
                    if self.voices[vi].buf_idx >= 28 {
                        self.decode_block(vi);
                    }
                    let idx = self.voices[vi].buf_idx;
                    self.voices[vi].last = self.voices[vi].buf[idx] as i32;
                    self.voices[vi].buf_idx = idx + 1;
                }
                // linear interpolation between the last two source samples
                let cur = if self.voices[vi].buf_idx < 28 {
                    self.voices[vi].buf[self.voices[vi].buf_idx] as i32
                } else {
                    self.voices[vi].last
                };
                let frac = self.voices[vi].counter as f64 / 4096.0;
                let last = self.voices[vi].last as f64;
                let raw = last + (cur as f64 - last) * frac;

                self.env_tick(vi);
                let s = raw * self.voices[vi].level as f64 / 32767.0;
                l += s * self.voices[vi].vol_l as f64 / 16384.0;
                r += s * self.voices[vi].vol_r as f64 / 16384.0;
            }
            if enabled && unmuted {
                left[i] = clamp1(l * self.main_vol_l as f64 / 16384.0 / 32768.0) as f32;
                right[i] = clamp1(r * self.main_vol_r as f64 / 16384.0 / 32768.0) as f32;
            } else {
                left[i] = 0.0;
                right[i] = 0.0;
            }
        }
    }

    // How many voices are currently producing sound (for diagnostics).
    pub fn active_voices(&self) -> u32 {
        self.voices.iter().filter(|v| v.on && v.level > 0).count() as u32
    }
}
