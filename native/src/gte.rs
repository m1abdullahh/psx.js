//! GTE — the Geometry Transformation Engine (coprocessor 2). Port of `src/gte.js`.
//!
//! A fixed-point vector-math unit: coordinates and matrix entries are 16-bit,
//! results accumulate in 44-bit "MAC" registers, shift right by 12, and saturate
//! into 16-bit "IR" registers. A FLAG register records every saturation/overflow.
//!
//! Porting notes: the JS uses float64 (exact to 2^53) for the 44-bit MAC math;
//! here those accumulators are `i64`. `d`/`c` register files are `i32` (the JS
//! `Int32Array`). Nested `ext44(...ext44(...))` calls are unrolled into temps
//! because `self.ext44(self.ext44(..))` cannot borrow `&mut self` twice.

const MAC44_MAX: i64 = 0x7ff_ffff_ffff; // 2^43 - 1
const MAC44_MIN: i64 = -0x800_0000_0000; // -2^43
const WRAP44: i64 = 0x1000_0000_0000; // 2^44
const HALF44: i64 = 0x800_0000_0000; // 2^43

#[inline]
fn s16lo(x: i32) -> i32 {
    (x << 16) >> 16
}
#[inline]
fn s16hi(x: i32) -> i32 {
    x >> 16
}
#[inline]
fn clz16(mut x: i32) -> i32 {
    x &= 0xffff;
    if x == 0 {
        return 16;
    }
    let mut n = 0;
    while x & 0x8000 == 0 {
        x <<= 1;
        n += 1;
    }
    n
}
/// LZCR = number of leading bits equal to the sign bit of LZCS (1..32).
fn leading_count(x: u32) -> i32 {
    let sign = (x >> 31) & 1;
    let mut n = 0;
    for i in (0..32).rev() {
        if (x >> i) & 1 == sign {
            n += 1;
        } else {
            break;
        }
    }
    n
}

// Unsigned Newton-Raphson reciprocal table used by the perspective divide.
const UNR: [i64; 257] = [
    0xff, 0xfd, 0xfb, 0xf9, 0xf7, 0xf5, 0xf3, 0xf1, 0xef, 0xee, 0xec, 0xea, 0xe8, 0xe6, 0xe4, 0xe3,
    0xe1, 0xdf, 0xdd, 0xdc, 0xda, 0xd8, 0xd6, 0xd5, 0xd3, 0xd1, 0xd0, 0xce, 0xcd, 0xcb, 0xc9, 0xc8,
    0xc6, 0xc5, 0xc3, 0xc1, 0xc0, 0xbe, 0xbd, 0xbb, 0xba, 0xb8, 0xb7, 0xb5, 0xb4, 0xb2, 0xb1, 0xb0,
    0xae, 0xad, 0xab, 0xaa, 0xa9, 0xa7, 0xa6, 0xa4, 0xa3, 0xa2, 0xa0, 0x9f, 0x9e, 0x9c, 0x9b, 0x9a,
    0x99, 0x97, 0x96, 0x95, 0x94, 0x92, 0x91, 0x90, 0x8f, 0x8d, 0x8c, 0x8b, 0x8a, 0x89, 0x87, 0x86,
    0x85, 0x84, 0x83, 0x82, 0x81, 0x7f, 0x7e, 0x7d, 0x7c, 0x7b, 0x7a, 0x79, 0x78, 0x77, 0x75, 0x74,
    0x73, 0x72, 0x71, 0x70, 0x6f, 0x6e, 0x6d, 0x6c, 0x6b, 0x6a, 0x69, 0x68, 0x67, 0x66, 0x65, 0x64,
    0x63, 0x62, 0x61, 0x60, 0x5f, 0x5e, 0x5d, 0x5d, 0x5c, 0x5b, 0x5a, 0x59, 0x58, 0x57, 0x56, 0x55,
    0x54, 0x53, 0x53, 0x52, 0x51, 0x50, 0x4f, 0x4e, 0x4d, 0x4d, 0x4c, 0x4b, 0x4a, 0x49, 0x48, 0x48,
    0x47, 0x46, 0x45, 0x44, 0x43, 0x43, 0x42, 0x41, 0x40, 0x3f, 0x3f, 0x3e, 0x3d, 0x3c, 0x3c, 0x3b,
    0x3a, 0x39, 0x39, 0x38, 0x37, 0x36, 0x36, 0x35, 0x34, 0x33, 0x33, 0x32, 0x31, 0x31, 0x30, 0x2f,
    0x2e, 0x2e, 0x2d, 0x2c, 0x2c, 0x2b, 0x2a, 0x2a, 0x29, 0x28, 0x28, 0x27, 0x26, 0x26, 0x25, 0x24,
    0x24, 0x23, 0x22, 0x22, 0x21, 0x20, 0x20, 0x1f, 0x1e, 0x1e, 0x1d, 0x1d, 0x1c, 0x1b, 0x1b, 0x1a,
    0x19, 0x19, 0x18, 0x18, 0x17, 0x16, 0x16, 0x15, 0x15, 0x14, 0x14, 0x13, 0x12, 0x12, 0x11, 0x11,
    0x10, 0x0f, 0x0f, 0x0e, 0x0e, 0x0d, 0x0d, 0x0c, 0x0c, 0x0b, 0x0a, 0x0a, 0x09, 0x09, 0x08, 0x08,
    0x07, 0x07, 0x06, 0x06, 0x05, 0x05, 0x04, 0x04, 0x03, 0x03, 0x02, 0x02, 0x01, 0x01, 0x00, 0x00,
    0x00,
];

pub struct Gte {
    d: [i32; 32], // data registers   (cop2r0..31)
    c: [i32; 32], // control registers (cop2r32..63)
    flag: u32,
}

impl Default for Gte {
    fn default() -> Self {
        Self::new()
    }
}

impl Gte {
    pub fn new() -> Self {
        Gte { d: [0; 32], c: [0; 32], flag: 0 }
    }

    // ---- register access (MFC2/MTC2/CFC2/CTC2) -----------------------------
    pub fn read_data(&mut self, i: u32) -> u32 {
        let i = (i & 31) as usize;
        match i {
            1 | 3 | 5 | 8 | 9 | 10 | 11 => s16lo(self.d[i]) as u32,
            7 | 16 | 17 | 18 | 19 => (self.d[i] & 0xffff) as u32,
            15 => self.d[14] as u32, // SXYP mirrors the last SXY
            28 | 29 => {
                let r = (self.d[9] >> 7).clamp(0, 0x1f);
                let g = (self.d[10] >> 7).clamp(0, 0x1f);
                let b = (self.d[11] >> 7).clamp(0, 0x1f);
                ((b << 10) | (g << 5) | r) as u32
            }
            _ => self.d[i] as u32,
        }
    }

    pub fn write_data(&mut self, i: u32, v: u32) {
        let i = (i & 31) as usize;
        let v = v as i32;
        match i {
            7 | 16 | 17 | 18 | 19 => self.d[i] = v & 0xffff, // unsigned Z
            // IR0..IR3 / VZ0..VZ2: 16-bit registers store the low 16 bits sign-
            // extended (hardware truncates — it does NOT keep the full word).
            8 | 9 | 10 | 11 => self.d[i] = (v << 16) >> 16,
            1 | 3 | 5 => self.d[i] = (v << 16) >> 16,
            15 => {
                // writing SXYP shifts the SXY fifo
                self.d[12] = self.d[13];
                self.d[13] = self.d[14];
                self.d[14] = v;
            }
            28 => {
                // IRGB: unpack into IR1..3 (<<7)
                self.d[28] = v & 0x7fff;
                self.d[9] = (v & 0x1f) << 7;
                self.d[10] = ((v >> 5) & 0x1f) << 7;
                self.d[11] = ((v >> 10) & 0x1f) << 7;
            }
            29 => {} // ORGB read-only
            30 => {
                self.d[30] = v;
                self.d[31] = leading_count(v as u32);
            } // LZCS -> LZCR
            31 => {} // LZCR read-only
            _ => self.d[i] = v,
        }
    }

    fn recompute_flag(&mut self) {
        self.flag &= 0x7ffff000;
        if self.flag & 0x7f87e000 != 0 {
            self.flag |= 0x80000000;
        }
        self.c[31] = self.flag as i32;
    }

    pub fn read_control(&mut self, i: u32) -> u32 {
        let i = (i & 31) as usize;
        match i {
            31 => self.flag,
            4 | 12 | 20 | 26 | 27 | 29 | 30 => s16lo(self.c[i]) as u32,
            _ => self.c[i] as u32,
        }
    }
    pub fn write_control(&mut self, i: u32, v: u32) {
        let i = (i & 31) as usize;
        if i == 31 {
            self.flag = v;
            self.recompute_flag();
        } else {
            self.c[i] = v as i32;
        }
    }

    // ---- field accessors ---------------------------------------------------
    fn vx0(&self) -> i32 { s16lo(self.d[0]) }
    fn vy0(&self) -> i32 { s16hi(self.d[0]) }
    fn vz0(&self) -> i32 { s16lo(self.d[1]) }
    fn vx1(&self) -> i32 { s16lo(self.d[2]) }
    fn vy1(&self) -> i32 { s16hi(self.d[2]) }
    fn vz1(&self) -> i32 { s16lo(self.d[3]) }
    fn vx2(&self) -> i32 { s16lo(self.d[4]) }
    fn vy2(&self) -> i32 { s16hi(self.d[4]) }
    fn vz2(&self) -> i32 { s16lo(self.d[5]) }
    fn vxn(&self, v: usize) -> i32 { [self.vx0(), self.vx1(), self.vx2()][v] }
    fn vyn(&self, v: usize) -> i32 { [self.vy0(), self.vy1(), self.vy2()][v] }
    fn vzn(&self, v: usize) -> i32 { [self.vz0(), self.vz1(), self.vz2()][v] }
    fn ir0(&self) -> i32 { s16lo(self.d[8]) }
    fn ir1(&self) -> i32 { s16lo(self.d[9]) }
    fn ir2(&self) -> i32 { s16lo(self.d[10]) }
    fn ir3(&self) -> i32 { s16lo(self.d[11]) }
    fn rgbc(&self) -> i32 { self.d[6] }
    fn rt11(&self) -> i32 { s16lo(self.c[0]) }
    fn rt22(&self) -> i32 { s16lo(self.c[2]) }
    fn rt33(&self) -> i32 { s16lo(self.c[4]) }
    fn l11(&self) -> i32 { s16lo(self.c[8]) }
    fn l12(&self) -> i32 { s16hi(self.c[8]) }
    fn l13(&self) -> i32 { s16lo(self.c[9]) }
    fn l21(&self) -> i32 { s16hi(self.c[9]) }
    fn l22(&self) -> i32 { s16lo(self.c[10]) }
    fn l23(&self) -> i32 { s16hi(self.c[10]) }
    fn l31(&self) -> i32 { s16lo(self.c[11]) }
    fn l32(&self) -> i32 { s16hi(self.c[11]) }
    fn l33(&self) -> i32 { s16lo(self.c[12]) }
    fn rbk(&self) -> i32 { self.c[13] }
    fn gbk(&self) -> i32 { self.c[14] }
    fn bbk(&self) -> i32 { self.c[15] }
    fn lr1(&self) -> i32 { s16lo(self.c[16]) }
    fn lr2(&self) -> i32 { s16hi(self.c[16]) }
    fn lr3(&self) -> i32 { s16lo(self.c[17]) }
    fn lg1(&self) -> i32 { s16hi(self.c[17]) }
    fn lg2(&self) -> i32 { s16lo(self.c[18]) }
    fn lg3(&self) -> i32 { s16hi(self.c[18]) }
    fn lb1(&self) -> i32 { s16lo(self.c[19]) }
    fn lb2(&self) -> i32 { s16hi(self.c[19]) }
    fn lb3(&self) -> i32 { s16lo(self.c[20]) }
    fn rfc(&self) -> i32 { self.c[21] }
    fn gfc(&self) -> i32 { self.c[22] }
    fn bfc(&self) -> i32 { self.c[23] }
    fn zsf3(&self) -> i32 { s16lo(self.c[29]) }
    fn zsf4(&self) -> i32 { s16lo(self.c[30]) }
    fn rgb_from_rgbc(&self) -> (i32, i32, i32) {
        let c = self.rgbc();
        (c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff)
    }
    fn sxy(&self, i: usize) -> (i32, i32) {
        let w = self.d[12 + i];
        (s16lo(w), s16hi(w))
    }

    // MVMVA matrix / vector / translation selectors.
    fn pick_matrix(&self, mx: u32) -> [i32; 9] {
        match mx {
            0 => [
                s16lo(self.c[0]), s16hi(self.c[0]), s16lo(self.c[1]),
                s16hi(self.c[1]), s16lo(self.c[2]), s16hi(self.c[2]),
                s16lo(self.c[3]), s16hi(self.c[3]), s16lo(self.c[4]),
            ],
            1 => [
                self.l11(), self.l12(), self.l13(),
                self.l21(), self.l22(), self.l23(),
                self.l31(), self.l32(), self.l33(),
            ],
            2 => [
                self.lr1(), self.lr2(), self.lr3(),
                self.lg1(), self.lg2(), self.lg3(),
                self.lb1(), self.lb2(), self.lb3(),
            ],
            // mx=3: garbage matrix (not zeros) — row 1 from RGBC red byte and IR0,
            // rows 2/3 repeat RT13 / RT22.
            _ => {
                let r4 = (self.rgbc() & 0xff) << 4;
                let rt13 = s16lo(self.c[1]);
                let rt22 = s16lo(self.c[2]);
                [-r4, r4, self.ir0(), rt13, rt13, rt13, rt22, rt22, rt22]
            }
        }
    }
    fn pick_vector(&self, vx: u32) -> [i32; 3] {
        match vx {
            0 => [self.vx0(), self.vy0(), self.vz0()],
            1 => [self.vx1(), self.vy1(), self.vz1()],
            2 => [self.vx2(), self.vy2(), self.vz2()],
            _ => [self.ir1(), self.ir2(), self.ir3()],
        }
    }
    fn pick_translation(&self, tx: u32) -> [i32; 3] {
        match tx {
            0 => [self.c[5], self.c[6], self.c[7]],    // TRX/TRY/TRZ
            1 => [self.c[13], self.c[14], self.c[15]], // RBK/GBK/BBK
            2 => [self.c[21], self.c[22], self.c[23]], // RFC/GFC/BFC
            _ => [0, 0, 0],
        }
    }

    // ---- MAC / IR machinery ------------------------------------------------
    fn check_mac44(&mut self, i: u32, value: i64) {
        if value > MAC44_MAX {
            self.flag |= 1 << (31 - i);
        } else if value < MAC44_MIN {
            self.flag |= 1 << (28 - i);
        }
    }
    fn set_mac(&mut self, i: u32, value: i64, sf: bool) -> i64 {
        self.check_mac44(i, value);
        let shifted = if sf { value.div_euclid(4096) } else { value };
        self.d[(24 + i) as usize] = shifted as i32;
        shifted
    }
    fn set_ir(&mut self, i: u32, value: i32, lm: bool) {
        let min = if lm { 0 } else { -0x8000 };
        let mut v = value;
        if v < min {
            v = min;
            self.flag |= 1 << (25 - i);
        } else if v > 0x7fff {
            v = 0x7fff;
            self.flag |= 1 << (25 - i);
        }
        self.d[(8 + i) as usize] = v;
    }
    fn set_mac_ir(&mut self, i: u32, value: i64, sf: bool, lm: bool) {
        self.set_mac(i, value, sf);
        let m = self.d[(24 + i) as usize];
        self.set_ir(i, m, lm);
    }
    /// One accumulator step of a dot product: flag 44-bit overflow, then wrap the
    /// value back into 44 bits (hardware truncates BETWEEN additions).
    fn ext44(&mut self, i: u32, v: i64) -> i64 {
        if v > MAC44_MAX {
            self.flag |= 1 << (31 - i);
        } else if v >= MAC44_MIN {
            return v; // fast path: in range
        } else {
            self.flag |= 1 << (28 - i);
        }
        let w = v.rem_euclid(WRAP44);
        if w >= HALF44 {
            w - WRAP44
        } else {
            w
        }
    }
    fn check_mac0(&mut self, value: i64) {
        if value > 0x7fffffff {
            self.flag |= 1 << 16;
        } else if value < -0x80000000 {
            self.flag |= 1 << 15;
        }
    }
    fn set_mac0(&mut self, value: i64) {
        self.check_mac0(value);
        self.d[24] = value as i32;
    }

    fn push_sz(&mut self, value: i64) {
        let mut v = value;
        if v < 0 {
            v = 0;
            self.flag |= 1 << 18;
        } else if v > 0xffff {
            v = 0xffff;
            self.flag |= 1 << 18;
        }
        self.d[16] = self.d[17];
        self.d[17] = self.d[18];
        self.d[18] = self.d[19];
        self.d[19] = v as i32;
    }
    fn push_sxy(&mut self, mut sx: i64, mut sy: i64) {
        if sx < -0x400 {
            sx = -0x400;
            self.flag |= 1 << 14;
        } else if sx > 0x3ff {
            sx = 0x3ff;
            self.flag |= 1 << 14;
        }
        if sy < -0x400 {
            sy = -0x400;
            self.flag |= 1 << 13;
        } else if sy > 0x3ff {
            sy = 0x3ff;
            self.flag |= 1 << 13;
        }
        self.d[12] = self.d[13];
        self.d[13] = self.d[14];
        self.d[14] = ((sx as u32 & 0xffff) | ((sy as u32 & 0xffff) << 16)) as i32;
    }
    fn set_ir0(&mut self, value: i64) {
        let mut v = value;
        if v < 0 {
            v = 0;
            self.flag |= 1 << 12;
        } else if v > 0x1000 {
            v = 0x1000;
            self.flag |= 1 << 12;
        }
        self.d[8] = v as i32;
    }
    fn clamp_color(&mut self, v: i32, flag_bit: u32) -> i32 {
        if v < 0 {
            self.flag |= 1 << flag_bit;
            return 0;
        }
        if v > 255 {
            self.flag |= 1 << flag_bit;
            return 255;
        }
        v
    }
    fn push_color(&mut self, r: i32, g: i32, b: i32) {
        let r = self.clamp_color(r, 21);
        let g = self.clamp_color(g, 20);
        let b = self.clamp_color(b, 19);
        let code = (self.rgbc() >> 24) & 0xff;
        self.d[20] = self.d[21];
        self.d[21] = self.d[22];
        self.d[22] = r | (g << 8) | (b << 16) | (code << 24);
    }
    fn set_otz(&mut self, value: i64) {
        let mut v = value;
        if v < 0 {
            v = 0;
            self.flag |= 1 << 18;
        } else if v > 0xffff {
            v = 0xffff;
            self.flag |= 1 << 18;
        }
        self.d[7] = v as i32;
    }

    // ---- the perspective divide (H*0x20000 / SZ3, Newton-Raphson) ----------
    fn divide(&mut self, sz3: i32) -> i64 {
        let h = (self.c[26] & 0xffff) as i64;
        if h < (sz3 as i64) * 2 {
            let z = clz16(sz3);
            let n = h << z;
            let mut d = (sz3 as i64) << z;
            let idx = (((d - 0x7fc0) >> 7) & 0x1ff) as usize;
            let u = UNR[idx] + 0x101;
            d = (0x2000080 - d * u) >> 8;
            d = (0x0000080 + d * u) >> 8;
            let q = (n * d + 0x8000).div_euclid(65536);
            return q.min(0x1ffff);
        }
        self.flag |= 1 << 17;
        0x1ffff
    }

    // ---- command dispatch --------------------------------------------------
    pub fn execute(&mut self, instr: u32) {
        let op = instr & 0x3f;
        let sf = (instr >> 19) & 1 != 0;
        let lm = (instr >> 10) & 1 != 0;
        let mx = (instr >> 17) & 3;
        let vx = (instr >> 15) & 3;
        let tx = (instr >> 13) & 3;
        self.flag = 0;

        match op {
            0x01 => self.rtps(0, sf, lm, true),
            0x06 => self.nclip(),
            0x0c => self.op_cp(sf, lm),
            0x10 => self.dpcs(sf, lm, false),
            0x11 => self.intpl(sf, lm),
            0x12 => self.mvmva(sf, lm, mx, vx, tx),
            0x13 => self.ncds(0, sf, lm),
            0x14 => self.cdp(sf, lm),
            0x16 => {
                for v in 0..3 {
                    self.ncds(v, sf, lm);
                }
            } // NCDT
            0x1b => self.nccs(0, sf, lm),
            0x1c => self.cc(sf, lm),
            0x1e => self.ncs(0, sf, lm),
            0x20 => {
                for v in 0..3 {
                    self.ncs(v, sf, lm);
                }
            } // NCT
            0x28 => self.sqr(sf, lm),
            0x29 => self.dpcs(sf, lm, true), // DCPL
            0x2a => self.dpct(sf, lm),       // DPCT
            0x2d => self.avsz3(),
            0x2e => self.avsz4(),
            0x30 => {
                for v in 0..3 {
                    self.rtps(v, sf, lm, v == 2);
                }
            } // RTPT
            0x3d => self.gpf(sf, lm),
            0x3e => self.gpl(sf, lm),
            0x3f => {
                for v in 0..3 {
                    self.nccs(v, sf, lm);
                }
            } // NCCT
            _ => {}
        }

        self.recompute_flag();
    }

    // RTPS / RTPT: rotate+translate a vertex, project to the screen, cue depth.
    fn rtps(&mut self, v: usize, sf: bool, lm: bool, last: bool) {
        let vxy = self.d[v * 2];
        let vzw = self.d[v * 2 + 1];
        let vx = ((vxy << 16) >> 16) as i64;
        let vy = (vxy >> 16) as i64;
        let vz = ((vzw << 16) >> 16) as i64;
        let rt11 = ((self.c[0] << 16) >> 16) as i64;
        let rt12 = (self.c[0] >> 16) as i64;
        let rt13 = ((self.c[1] << 16) >> 16) as i64;
        let rt21 = (self.c[1] >> 16) as i64;
        let rt22 = ((self.c[2] << 16) >> 16) as i64;
        let rt23 = (self.c[2] >> 16) as i64;
        let rt31 = ((self.c[3] << 16) >> 16) as i64;
        let rt32 = (self.c[3] >> 16) as i64;
        let rt33 = ((self.c[4] << 16) >> 16) as i64;
        let trx = self.c[5] as i64;
        let tryy = self.c[6] as i64;
        let trz = self.c[7] as i64;

        let mut ax = self.ext44(1, trx * 0x1000 + rt11 * vx);
        ax = self.ext44(1, ax + rt12 * vy);
        let raw_x = self.ext44(1, ax + rt13 * vz);
        let mut ay = self.ext44(2, tryy * 0x1000 + rt21 * vx);
        ay = self.ext44(2, ay + rt22 * vy);
        let raw_y = self.ext44(2, ay + rt23 * vz);
        let mut az = self.ext44(3, trz * 0x1000 + rt31 * vx);
        az = self.ext44(3, az + rt32 * vy);
        let raw_z = self.ext44(3, az + rt33 * vz);

        self.set_mac_ir(1, raw_x, sf, lm);
        self.set_mac_ir(2, raw_y, sf, lm);
        let z12 = raw_z.div_euclid(4096);
        self.d[27] = (if sf { z12 } else { raw_z }) as i32;
        // RTPS quirk: IR3's VALUE clamps the stored MAC3 respecting lm, but its
        // saturation FLAG is judged on the >>12 value regardless of sf.
        {
            let mut vv = self.d[27];
            let min = if lm { 0 } else { -0x8000 };
            if vv < min {
                vv = min;
            } else if vv > 0x7fff {
                vv = 0x7fff;
            }
            if z12 < -0x8000 || z12 > 0x7fff {
                self.flag |= 1 << 22;
            }
            self.d[11] = vv;
        }
        self.push_sz(z12);

        let sz3 = self.d[19];
        let div = self.divide(sz3); // H*0x20000 / SZ3
        let ir1 = self.ir1() as i64;
        let ir2 = self.ir2() as i64;
        let ofx = self.c[24] as i64;
        let ofy = self.c[25] as i64;
        let px = div * ir1 + ofx;
        let py = div * ir2 + ofy;
        self.check_mac0(px);
        self.set_mac0(py);
        self.push_sxy(px.div_euclid(65536), py.div_euclid(65536));

        if last {
            let dqa = s16lo(self.c[27]) as i64;
            let dqb = self.c[28] as i64;
            let mac0 = div * dqa + dqb;
            self.set_mac0(mac0);
            self.set_ir0(mac0.div_euclid(4096));
        }
    }

    fn nclip(&mut self) {
        let (sx0, sy0) = self.sxy(0);
        let (sx1, sy1) = self.sxy(1);
        let (sx2, sy2) = self.sxy(2);
        let v = sx0 as i64 * (sy1 - sy2) as i64
            + sx1 as i64 * (sy2 - sy0) as i64
            + sx2 as i64 * (sy0 - sy1) as i64;
        self.set_mac0(v);
    }

    fn avsz3(&mut self) {
        let v = self.zsf3() as i64 * (self.d[17] + self.d[18] + self.d[19]) as i64;
        self.set_mac0(v);
        self.set_otz(v.div_euclid(4096));
    }
    fn avsz4(&mut self) {
        let v =
            self.zsf4() as i64 * (self.d[16] + self.d[17] + self.d[18] + self.d[19]) as i64;
        self.set_mac0(v);
        self.set_otz(v.div_euclid(4096));
    }

    fn mvmva(&mut self, sf: bool, lm: bool, mx: u32, vx: u32, tx: u32) {
        let m = self.pick_matrix(mx);
        let vv = self.pick_vector(vx);
        let t = self.pick_translation(tx);
        for i in 0..3usize {
            let ii = (i + 1) as u32;
            let mut acc = self.ext44(ii, t[i] as i64 * 0x1000 + m[i * 3] as i64 * vv[0] as i64);
            if tx == 2 {
                // hardware bug: with the FC translation, the (FC + first product)
                // sum only IR-saturation-checks (lm=0) and is then thrown away.
                let tt = (if sf { acc.div_euclid(4096) } else { acc }) as i32;
                if tt < -0x8000 || tt > 0x7fff {
                    self.flag |= 1 << (24 - i as u32);
                }
                acc = self.ext44(ii, m[i * 3 + 1] as i64 * vv[1] as i64);
            } else {
                acc = self.ext44(ii, acc + m[i * 3 + 1] as i64 * vv[1] as i64);
            }
            acc = self.ext44(ii, acc + m[i * 3 + 2] as i64 * vv[2] as i64);
            self.set_mac_ir(ii, acc, sf, lm);
        }
    }

    fn sqr(&mut self, sf: bool, lm: bool) {
        let ir1 = self.ir1() as i64;
        let ir2 = self.ir2() as i64;
        let ir3 = self.ir3() as i64;
        self.set_mac_ir(1, ir1 * ir1, sf, lm);
        self.set_mac_ir(2, ir2 * ir2, sf, lm);
        self.set_mac_ir(3, ir3 * ir3, sf, lm);
    }
    fn op_cp(&mut self, sf: bool, lm: bool) {
        let d1 = self.rt11() as i64;
        let d2 = self.rt22() as i64;
        let d3 = self.rt33() as i64;
        let ir1 = self.ir1() as i64;
        let ir2 = self.ir2() as i64;
        let ir3 = self.ir3() as i64;
        self.set_mac_ir(1, d2 * ir3 - d3 * ir2, sf, lm);
        self.set_mac_ir(2, d3 * ir1 - d1 * ir3, sf, lm);
        self.set_mac_ir(3, d1 * ir2 - d2 * ir1, sf, lm);
    }

    // ---- lighting family ---------------------------------------------------
    fn light_vector(&mut self, v: usize, sf: bool, lm: bool) {
        let nx = self.vxn(v) as i64;
        let ny = self.vyn(v) as i64;
        let nz = self.vzn(v) as i64;
        let (l11, l12, l13) = (self.l11() as i64, self.l12() as i64, self.l13() as i64);
        let (l21, l22, l23) = (self.l21() as i64, self.l22() as i64, self.l23() as i64);
        let (l31, l32, l33) = (self.l31() as i64, self.l32() as i64, self.l33() as i64);
        self.set_mac_ir(1, l11 * nx + l12 * ny + l13 * nz, sf, lm);
        self.set_mac_ir(2, l21 * nx + l22 * ny + l23 * nz, sf, lm);
        self.set_mac_ir(3, l31 * nx + l32 * ny + l33 * nz, sf, lm);
    }
    fn light_color(&mut self, sf: bool, lm: bool) {
        let ir1 = self.ir1() as i64;
        let ir2 = self.ir2() as i64;
        let ir3 = self.ir3() as i64;
        let (rbk, gbk, bbk) = (self.rbk() as i64, self.gbk() as i64, self.bbk() as i64);
        let (lr1, lr2, lr3) = (self.lr1() as i64, self.lr2() as i64, self.lr3() as i64);
        let (lg1, lg2, lg3) = (self.lg1() as i64, self.lg2() as i64, self.lg3() as i64);
        let (lb1, lb2, lb3) = (self.lb1() as i64, self.lb2() as i64, self.lb3() as i64);

        let mut a = self.ext44(1, rbk * 0x1000 + lr1 * ir1);
        a = self.ext44(1, a + lr2 * ir2);
        let f = self.ext44(1, a + lr3 * ir3);
        self.set_mac_ir(1, f, sf, lm);
        let mut a = self.ext44(2, gbk * 0x1000 + lg1 * ir1);
        a = self.ext44(2, a + lg2 * ir2);
        let f = self.ext44(2, a + lg3 * ir3);
        self.set_mac_ir(2, f, sf, lm);
        let mut a = self.ext44(3, bbk * 0x1000 + lb1 * ir1);
        a = self.ext44(3, a + lb2 * ir2);
        let f = self.ext44(3, a + lb3 * ir3);
        self.set_mac_ir(3, f, sf, lm);
    }

    fn ncs(&mut self, v: usize, sf: bool, lm: bool) {
        self.light_vector(v, sf, lm);
        self.light_color(sf, lm);
        let (c1, c2, c3) = (self.d[25] >> 4, self.d[26] >> 4, self.d[27] >> 4);
        self.push_color(c1, c2, c3);
    }
    fn nccs(&mut self, v: usize, sf: bool, lm: bool) {
        self.light_vector(v, sf, lm);
        self.light_color(sf, lm);
        let (r, g, b) = self.rgb_from_rgbc();
        let ir1 = self.ir1() as i64;
        let ir2 = self.ir2() as i64;
        let ir3 = self.ir3() as i64;
        self.set_mac_ir(1, (r as i64 * ir1) << 4, sf, lm);
        self.set_mac_ir(2, (g as i64 * ir2) << 4, sf, lm);
        self.set_mac_ir(3, (b as i64 * ir3) << 4, sf, lm);
        let (c1, c2, c3) = (self.d[25] >> 4, self.d[26] >> 4, self.d[27] >> 4);
        self.push_color(c1, c2, c3);
    }
    fn ncds(&mut self, v: usize, sf: bool, lm: bool) {
        self.light_vector(v, sf, lm);
        self.light_color(sf, lm);
        let (r, g, b) = self.rgb_from_rgbc();
        let ir1 = self.ir1() as i64;
        let ir2 = self.ir2() as i64;
        let ir3 = self.ir3() as i64;
        self.depth_cue(r as i64 * ir1, g as i64 * ir2, b as i64 * ir3, sf, lm);
    }
    // depth cueing: interpolate the lit color toward the far color by IR0
    fn depth_cue(&mut self, r: i64, g: i64, b: i64, sf: bool, lm: bool) {
        let mac_r = r << 4;
        let mac_g = g << 4;
        let mac_b = b << 4;
        let rfc = self.rfc() as i64;
        let gfc = self.gfc() as i64;
        let bfc = self.bfc() as i64;
        self.set_mac(1, rfc * 0x1000 - mac_r, sf);
        let fr = self.d[25];
        self.set_mac(2, gfc * 0x1000 - mac_g, sf);
        let fg = self.d[26];
        self.set_mac(3, bfc * 0x1000 - mac_b, sf);
        let fb = self.d[27];
        // the temporary always saturates with lm=0
        self.set_ir(1, fr, false);
        self.set_ir(2, fg, false);
        self.set_ir(3, fb, false);
        let ir0 = self.ir0() as i64;
        let d9 = self.d[9] as i64;
        let d10 = self.d[10] as i64;
        let d11 = self.d[11] as i64;
        self.set_mac_ir(1, mac_r + ir0 * d9, sf, lm);
        self.set_mac_ir(2, mac_g + ir0 * d10, sf, lm);
        self.set_mac_ir(3, mac_b + ir0 * d11, sf, lm);
        let (c1, c2, c3) = (self.d[25] >> 4, self.d[26] >> 4, self.d[27] >> 4);
        self.push_color(c1, c2, c3);
    }

    fn cc(&mut self, sf: bool, lm: bool) {
        self.light_color(sf, lm);
        let (r, g, b) = self.rgb_from_rgbc();
        let ir1 = self.ir1() as i64;
        let ir2 = self.ir2() as i64;
        let ir3 = self.ir3() as i64;
        self.set_mac_ir(1, (r as i64 * ir1) << 4, sf, lm);
        self.set_mac_ir(2, (g as i64 * ir2) << 4, sf, lm);
        self.set_mac_ir(3, (b as i64 * ir3) << 4, sf, lm);
        let (c1, c2, c3) = (self.d[25] >> 4, self.d[26] >> 4, self.d[27] >> 4);
        self.push_color(c1, c2, c3);
    }
    fn cdp(&mut self, sf: bool, lm: bool) {
        self.light_color(sf, lm);
        let (r, g, b) = self.rgb_from_rgbc();
        let ir1 = self.ir1() as i64;
        let ir2 = self.ir2() as i64;
        let ir3 = self.ir3() as i64;
        self.depth_cue(r as i64 * ir1, g as i64 * ir2, b as i64 * ir3, sf, lm);
    }
    // DPCS: fade RGBC toward the far color. DCPL: fade (RGBC * IR) instead.
    fn dpcs(&mut self, sf: bool, lm: bool, use_ir: bool) {
        let c = self.rgbc();
        let (r, g, b);
        if use_ir {
            let ir1 = self.ir1() as i64;
            let ir2 = self.ir2() as i64;
            let ir3 = self.ir3() as i64;
            r = (c & 0xff) as i64 * ir1 * 16;
            g = ((c >> 8) & 0xff) as i64 * ir2 * 16;
            b = ((c >> 16) & 0xff) as i64 * ir3 * 16;
        } else {
            r = (c & 0xff) as i64 * 0x10000;
            g = ((c >> 8) & 0xff) as i64 * 0x10000;
            b = ((c >> 16) & 0xff) as i64 * 0x10000;
        }
        self.depth_cue_fc(r, g, b, sf, lm);
    }
    fn dpct(&mut self, sf: bool, lm: bool) {
        // three rounds, each fading the OLDEST color-fifo entry (RGB0)
        for _ in 0..3 {
            let c = self.d[20];
            self.depth_cue_fc(
                (c & 0xff) as i64 * 0x10000,
                ((c >> 8) & 0xff) as i64 * 0x10000,
                ((c >> 16) & 0xff) as i64 * 0x10000,
                sf,
                lm,
            );
        }
    }
    fn intpl(&mut self, sf: bool, lm: bool) {
        let ir1 = self.ir1() as i64;
        let ir2 = self.ir2() as i64;
        let ir3 = self.ir3() as i64;
        self.depth_cue_fc(ir1 * 0x1000, ir2 * 0x1000, ir3 * 0x1000, sf, lm);
    }
    // src + IR0*(FC - src), sources at full MAC scale (color<<16 / IR<<12)
    fn depth_cue_fc(&mut self, src_r: i64, src_g: i64, src_b: i64, sf: bool, lm: bool) {
        let ir0 = self.ir0() as i64;
        let rfc = self.rfc() as i64;
        let gfc = self.gfc() as i64;
        let bfc = self.bfc() as i64;
        let t1 = self.fc_term(1, rfc * 0x1000 - src_r, sf) as i64;
        let t2 = self.fc_term(2, gfc * 0x1000 - src_g, sf) as i64;
        let t3 = self.fc_term(3, bfc * 0x1000 - src_b, sf) as i64;
        self.set_mac_ir(1, src_r + ir0 * t1, sf, lm);
        self.set_mac_ir(2, src_g + ir0 * t2, sf, lm);
        self.set_mac_ir(3, src_b + ir0 * t3, sf, lm);
        let (c1, c2, c3) = (self.d[25] >> 4, self.d[26] >> 4, self.d[27] >> 4);
        self.push_color(c1, c2, c3);
    }
    // the inner far-color difference: 44-bit-check, shift by sf, saturate to s16
    fn fc_term(&mut self, i: u32, v: i64, sf: bool) -> i32 {
        self.check_mac44(i, v);
        let mut s = (if sf { v.div_euclid(4096) } else { v }) as i32;
        if s < -0x8000 {
            s = -0x8000;
            self.flag |= 1 << (25 - i);
        } else if s > 0x7fff {
            s = 0x7fff;
            self.flag |= 1 << (25 - i);
        }
        s
    }

    fn gpf(&mut self, sf: bool, lm: bool) {
        let ir0 = self.ir0() as i64;
        let ir1 = self.ir1() as i64;
        let ir2 = self.ir2() as i64;
        let ir3 = self.ir3() as i64;
        self.set_mac_ir(1, ir0 * ir1, sf, lm);
        self.set_mac_ir(2, ir0 * ir2, sf, lm);
        self.set_mac_ir(3, ir0 * ir3, sf, lm);
        let (c1, c2, c3) = (self.d[25] >> 4, self.d[26] >> 4, self.d[27] >> 4);
        self.push_color(c1, c2, c3);
    }
    fn gpl(&mut self, sf: bool, lm: bool) {
        let base1 = if sf { self.d[25] as i64 * 4096 } else { self.d[25] as i64 };
        let base2 = if sf { self.d[26] as i64 * 4096 } else { self.d[26] as i64 };
        let base3 = if sf { self.d[27] as i64 * 4096 } else { self.d[27] as i64 };
        let ir0 = self.ir0() as i64;
        let ir1 = self.ir1() as i64;
        let ir2 = self.ir2() as i64;
        let ir3 = self.ir3() as i64;
        self.set_mac_ir(1, ir0 * ir1 + base1, sf, lm);
        self.set_mac_ir(2, ir0 * ir2 + base2, sf, lm);
        self.set_mac_ir(3, ir0 * ir3 + base3, sf, lm);
        let (c1, c2, c3) = (self.d[25] >> 4, self.d[26] >> 4, self.d[27] >> 4);
        self.push_color(c1, c2, c3);
    }
}
