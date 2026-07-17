// gte.js — the Geometry Transformation Engine (coprocessor 2).
//
// This is the one PS1 part with no Game Boy analogue: a fixed-point vector-math
// unit that does all the 3D heavy lifting. The CPU has no floating point, so
// games hand vertices and matrices to the GTE, kick off an operation, and read
// back projected screen coordinates, depth values and lit colors.
//
// It works in fixed point. Coordinates and matrix entries are 16-bit; results
// accumulate in 44-bit "MAC" registers, get shifted right by 12 to drop the
// fractional part, and saturate into 16-bit "IR" registers. A big FLAG register
// records every saturation/overflow so software can detect precision loss.
//
// Register map (data cop2r0..31, control cop2r32..63): the comments on the
// helpers below name each field. The heavy operations are RTPS/RTPT (project a
// vertex to the screen) and MVMVA (a general matrix*vector + vector), plus the
// lighting ops (NCDS/NCDT...) and the ordering-table helpers (AVSZ3/AVSZ4).

const s16 = (x) => (x << 16) >> 16;
const s16lo = (x) => (x << 16) >> 16;
const s16hi = (x) => x >> 16;
const u16 = (x) => x & 0xffff;

// Unsigned Newton-Raphson reciprocal table used by the perspective divide.
const UNR = [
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

export class GTE {
  constructor() {
    this.d = new Int32Array(32);   // data registers   (cop2r0..31)
    this.c = new Int32Array(32);   // control registers (cop2r32..63)
    this.flag = 0;
  }

  // ---- register access (MFC2/MTC2/CFC2/CTC2) -----------------------------
  readData(i) {
    switch (i) {
      // 16-bit signed registers read back sign-extended
      case 1: case 3: case 5: case 8: case 9: case 10: case 11:
        return s16lo(this.d[i]);
      // 16-bit unsigned registers read back with the high half cleared
      case 7: case 16: case 17: case 18: case 19:
        return this.d[i] & 0xffff;
      case 15: return this.d[14];                 // SXYP mirrors the last SXY
      case 28: case 29: {                          // IRGB/ORGB: pack IR1..3 >> 7
        const r = Math.min(0x1f, Math.max(0, this.d[9] >> 7));
        const g = Math.min(0x1f, Math.max(0, this.d[10] >> 7));
        const b = Math.min(0x1f, Math.max(0, this.d[11] >> 7));
        return (b << 10) | (g << 5) | r;
      }
      default: return this.d[i] | 0;
    }
  }

  writeData(i, v) {
    v |= 0;
    switch (i) {
      case 7: case 16: case 17: case 18: case 19: this.d[i] = v & 0xffff; break; // unsigned Z
      // IR0..IR3 are 16-bit registers: a direct write stores the low 16 bits
      // sign-extended (hardware truncates — it does NOT keep the full word).
      // Games write animation intermediates here that overflow 16 bits and
      // rely on the truncation; keeping the raw value exploded character
      // meshes through MVMVA/GPF/SQR.
      case 8: case 9: case 10: case 11: this.d[i] = (v << 16) >> 16; break;
      // VZ0/VZ1/VZ2 are 16-bit too
      case 1: case 3: case 5: this.d[i] = (v << 16) >> 16; break;
      case 15: // writing SXYP shifts the SXY fifo
        this.d[12] = this.d[13]; this.d[13] = this.d[14]; this.d[14] = v; break;
      case 28: // IRGB: unpack into IR1..3 (<<7)
        this.d[28] = v & 0x7fff;
        this.d[9] = (v & 0x1f) << 7; this.d[10] = ((v >> 5) & 0x1f) << 7; this.d[11] = ((v >> 10) & 0x1f) << 7;
        break;
      case 29: break; // ORGB read-only
      case 30: this.d[30] = v; this.d[31] = leadingCount(v); break; // LZCS -> LZCR
      case 31: break; // LZCR read-only
      default: this.d[i] = v;
    }
  }

  // FLAG (c31): bits 12..30 are the individual flags, bit 31 is their OR of the
  // "serious" ones, bits 0..11 are unused. Recompute after any change.
  recomputeFlag() {
    this.flag &= 0x7ffff000;
    if (this.flag & 0x7f87e000) this.flag |= 0x80000000;
    this.c[31] = this.flag | 0;
  }

  readControl(i) {
    switch (i) {
      case 31: return this.flag | 0;               // FLAG
      // 16-bit registers that read back sign-extended: the lone 9th element of
      // each 3x3 matrix (RT33/L33/LB3), plus H, DQA, ZSF3 and ZSF4. (H is a
      // hardware quirk: used as unsigned but read as signed.)
      case 4: case 12: case 20: case 26: case 27: case 29: case 30:
        return s16lo(this.c[i]);
      default: return this.c[i] | 0;
    }
  }
  writeControl(i, v) { if (i === 31) { this.flag = v | 0; this.recomputeFlag(); } else this.c[i] = v | 0; }

  // ---- field accessors ---------------------------------------------------
  get VX0() { return s16lo(this.d[0]); } get VY0() { return s16hi(this.d[0]); } get VZ0() { return s16lo(this.d[1]); }
  get VX1() { return s16lo(this.d[2]); } get VY1() { return s16hi(this.d[2]); } get VZ1() { return s16lo(this.d[3]); }
  get VX2() { return s16lo(this.d[4]); } get VY2() { return s16hi(this.d[4]); } get VZ2() { return s16lo(this.d[5]); }
  get IR0() { return (this.d[8] << 16) >> 16; }
  get IR1() { return (this.d[9] << 16) >> 16; } get IR2() { return (this.d[10] << 16) >> 16; } get IR3() { return (this.d[11] << 16) >> 16; }
  get RGBC() { return this.d[6]; }
  // rotation matrix
  get RT11() { return s16lo(this.c[0]); } get RT12() { return s16hi(this.c[0]); }
  get RT13() { return s16lo(this.c[1]); } get RT21() { return s16hi(this.c[1]); }
  get RT22() { return s16lo(this.c[2]); } get RT23() { return s16hi(this.c[2]); }
  get RT31() { return s16lo(this.c[3]); } get RT32() { return s16hi(this.c[3]); }
  get RT33() { return s16lo(this.c[4]); }
  get TRX() { return this.c[5]; } get TRY() { return this.c[6]; } get TRZ() { return this.c[7]; }
  // light matrix
  get L11() { return s16lo(this.c[8]); } get L12() { return s16hi(this.c[8]); }
  get L13() { return s16lo(this.c[9]); } get L21() { return s16hi(this.c[9]); }
  get L22() { return s16lo(this.c[10]); } get L23() { return s16hi(this.c[10]); }
  get L31() { return s16lo(this.c[11]); } get L32() { return s16hi(this.c[11]); }
  get L33() { return s16lo(this.c[12]); }
  get RBK() { return this.c[13]; } get GBK() { return this.c[14]; } get BBK() { return this.c[15]; }
  // light color matrix
  get LR1() { return s16lo(this.c[16]); } get LR2() { return s16hi(this.c[16]); }
  get LR3() { return s16lo(this.c[17]); } get LG1() { return s16hi(this.c[17]); }
  get LG2() { return s16lo(this.c[18]); } get LG3() { return s16hi(this.c[18]); }
  get LB1() { return s16lo(this.c[19]); } get LB2() { return s16hi(this.c[19]); }
  get LB3() { return s16lo(this.c[20]); }
  get RFC() { return this.c[21]; } get GFC() { return this.c[22]; } get BFC() { return this.c[23]; }
  get OFX() { return this.c[24]; } get OFY() { return this.c[25]; }
  get H() { return this.c[26] & 0xffff; }
  get DQA() { return s16lo(this.c[27]); } get DQB() { return this.c[28]; }
  get ZSF3() { return s16lo(this.c[29]); } get ZSF4() { return s16lo(this.c[30]); }

  // ---- MAC / IR machinery ------------------------------------------------
  // Set MAC1..3 (checking 44-bit overflow), shift by sf*12, then saturate into
  // the matching IR register.
  setMac(i, value, sf) {
    this.checkMac44(i, value);
    const shifted = sf ? Math.floor(value / 4096) : value;
    this.d[24 + i] = shifted | 0;          // MAC1=d25, MAC2=d26, MAC3=d27
    return shifted;
  }
  setIr(i, value, lm) {
    const min = lm ? 0 : -0x8000;
    let v = value;
    // IR1/IR2/IR3 saturation flags are bits 24/23/22
    if (v < min) { v = min; this.flag |= 1 << (25 - i); }
    else if (v > 0x7fff) { v = 0x7fff; this.flag |= 1 << (25 - i); }
    this.d[8 + i] = v;
  }
  // IR saturation is judged on the MAC *register* value — i.e. the low 32 bits
  // of the shifted result, not the full 44-bit value. With sf=0 a big result
  // wraps at 2^31 and can saturate with the OPPOSITE sign of the true value.
  setMacIr(i, value, sf, lm) { this.setMac(i, value, sf); this.setIr(i, this.d[24 + i], lm); }

  checkMac44(i, value) {
    // MAC1 pos=30 neg=27, MAC2 pos=29 neg=26, MAC3 pos=28 neg=25
    if (value > 0x7ffffffffff) this.flag |= 1 << (31 - i);
    else if (value < -0x80000000000) this.flag |= 1 << (28 - i);
  }
  // One accumulator step of a dot product: flag 44-bit overflow, then wrap the
  // value back into 44 bits. Hardware truncates BETWEEN additions, so a huge
  // intermediate poisons the following steps with the wrapped value.
  ext44(i, v) {
    if (v > 0x7ffffffffff) this.flag |= 1 << (31 - i);
    else if (v >= -0x80000000000) return v;      // fast path: in range
    else this.flag |= 1 << (28 - i);
    v = ((v % 0x100000000000) + 0x100000000000) % 0x100000000000;
    return v >= 0x80000000000 ? v - 0x100000000000 : v;
  }
  checkMac0(value) {
    if (value > 0x7fffffff) this.flag |= 1 << 16;
    else if (value < -0x80000000) this.flag |= 1 << 15;
  }
  setMac0(value) { this.checkMac0(value); this.d[24] = value | 0; }

  pushSZ(value) {
    let v = value;
    if (v < 0) { v = 0; this.flag |= 1 << 18; } else if (v > 0xffff) { v = 0xffff; this.flag |= 1 << 18; }
    this.d[16] = this.d[17]; this.d[17] = this.d[18]; this.d[18] = this.d[19]; this.d[19] = v;
  }
  pushSXY(sx, sy) {
    if (sx < -0x400) { sx = -0x400; this.flag |= 1 << 14; } else if (sx > 0x3ff) { sx = 0x3ff; this.flag |= 1 << 14; }
    if (sy < -0x400) { sy = -0x400; this.flag |= 1 << 13; } else if (sy > 0x3ff) { sy = 0x3ff; this.flag |= 1 << 13; }
    this.d[12] = this.d[13]; this.d[13] = this.d[14]; this.d[14] = (u16(sx) | (u16(sy) << 16)) | 0;
  }
  setIr0(value) {
    let v = value;
    if (v < 0) { v = 0; this.flag |= 1 << 12; } else if (v > 0x1000) { v = 0x1000; this.flag |= 1 << 12; }
    this.d[8] = v;
  }
  pushColor(r, g, b) {
    r = this.clampColor(r, 21); g = this.clampColor(g, 20); b = this.clampColor(b, 19);
    const code = (this.RGBC >> 24) & 0xff;
    this.d[20] = this.d[21]; this.d[21] = this.d[22];
    this.d[22] = (r | (g << 8) | (b << 16) | (code << 24)) | 0;
  }
  clampColor(v, flagBit) { if (v < 0) { this.flag |= 1 << flagBit; return 0; } if (v > 255) { this.flag |= 1 << flagBit; return 255; } return v; }

  // ---- the perspective divide (H*0x20000 / SZ3, Newton-Raphson) ----------
  divide(sz3) {
    const h = this.H;
    if (h < sz3 * 2) {
      const z = clz16(sz3);
      let n = h << z;
      let d = sz3 << z;
      const u = UNR[((d - 0x7fc0) >> 7) & 0x1ff] + 0x101;
      d = ((0x2000080 - d * u) >> 8);
      d = ((0x0000080 + d * u) >> 8);
      // n*d is up to ~2^33 — JS shift operators wrap at 32 bits, which used to
      // zero the quotient for close-to-camera vertices (the "exploded polygon"
      // glitch). Divide as a float and floor instead.
      return Math.min(0x1ffff, Math.floor((n * d + 0x8000) / 65536));
    }
    this.flag |= 1 << 17;
    return 0x1ffff;
  }

  // ---- command dispatch --------------------------------------------------
  execute(instr) {
    const op = instr & 0x3f;
    const sf = (instr >> 19) & 1;
    const lm = (instr >> 10) & 1;
    const mx = (instr >> 17) & 3; // MVMVA matrix
    const vx = (instr >> 15) & 3; // MVMVA vector
    const tx = (instr >> 13) & 3; // MVMVA translation
    this.flag = 0;

    switch (op) {
      case 0x01: this.rtps(0, sf, lm, true); break;
      case 0x06: this.nclip(); break;
      case 0x0c: this.op(sf, lm); break;
      case 0x10: this.dpcs(sf, lm, false); break;
      case 0x11: this.intpl(sf, lm); break;
      case 0x12: this.mvmva(sf, lm, mx, vx, tx); break;
      case 0x13: this.ncds(0, sf, lm); break;
      case 0x14: this.cdp(sf, lm); break;
      case 0x16: for (let v = 0; v < 3; v++) this.ncds(v, sf, lm); break; // NCDT
      case 0x1b: this.nccs(0, sf, lm); break;
      case 0x1c: this.cc(sf, lm); break;
      case 0x1e: this.ncs(0, sf, lm); break;
      case 0x20: for (let v = 0; v < 3; v++) this.ncs(v, sf, lm); break;  // NCT
      case 0x28: this.sqr(sf, lm); break;
      case 0x29: this.dpcs(sf, lm, true); break; // DCPL
      case 0x2a: this.dpct(sf, lm); break;       // DPCT
      case 0x2d: this.avsz3(); break;
      case 0x2e: this.avsz4(); break;
      case 0x30: for (let v = 0; v < 3; v++) this.rtps(v, sf, lm, v === 2); break; // RTPT
      case 0x3d: this.gpf(sf, lm); break;
      case 0x3e: this.gpl(sf, lm); break;
      case 0x3f: for (let v = 0; v < 3; v++) this.nccs(v, sf, lm); break;  // NCCT
      default: break;
    }

    this.recomputeFlag();
  }

  vx(v) { return [this.VX0, this.VX1, this.VX2][v]; }
  vy(v) { return [this.VY0, this.VY1, this.VY2][v]; }
  vz(v) { return [this.VZ0, this.VZ1, this.VZ2][v]; }

  // RTPS / RTPT: rotate+translate a vertex, project to the screen, cue depth.
  // This is the hottest GTE op (thousands of calls per frame in a 3D game), so
  // it reads its fields directly instead of through the convenience getters.
  rtps(v, sf, lm, last) {
    const c = this.c, d = this.d;
    const vxy = d[v * 2], vzw = d[v * 2 + 1];
    const vx = (vxy << 16) >> 16, vy = vxy >> 16, vz = (vzw << 16) >> 16;
    const rt11 = (c[0] << 16) >> 16, rt12 = c[0] >> 16;
    const rt13 = (c[1] << 16) >> 16, rt21 = c[1] >> 16;
    const rt22 = (c[2] << 16) >> 16, rt23 = c[2] >> 16;
    const rt31 = (c[3] << 16) >> 16, rt32 = c[3] >> 16;
    const rt33 = (c[4] << 16) >> 16;
    const rawX = this.ext44(1, this.ext44(1, this.ext44(1, c[5] * 0x1000 + rt11 * vx) + rt12 * vy) + rt13 * vz);
    const rawY = this.ext44(2, this.ext44(2, this.ext44(2, c[6] * 0x1000 + rt21 * vx) + rt22 * vy) + rt23 * vz);
    const rawZ = this.ext44(3, this.ext44(3, this.ext44(3, c[7] * 0x1000 + rt31 * vx) + rt32 * vy) + rt33 * vz);
    this.setMacIr(1, rawX, sf, lm);
    this.setMacIr(2, rawY, sf, lm);
    const z12 = Math.floor(rawZ / 4096);
    this.d[27] = (sf ? z12 : rawZ) | 0;
    // RTPS quirk: IR3's VALUE clamps the stored (32-bit) MAC3 respecting lm,
    // but its saturation FLAG is judged on the >>12 value regardless of sf.
    {
      let v = this.d[27];
      const min = lm ? 0 : -0x8000;
      if (v < min) v = min; else if (v > 0x7fff) v = 0x7fff;
      if (z12 < -0x8000 || z12 > 0x7fff) this.flag |= 1 << 22;
      this.d[11] = v;
    }
    this.pushSZ(z12);

    const div = this.divide(this.d[19]);           // H*0x20000 / SZ3
    // both screen coordinates overflow-check MAC0; the register keeps the LAST
    const px = div * this.IR1 + this.OFX;
    const py = div * this.IR2 + this.OFY;
    this.checkMac0(px);
    this.setMac0(py);
    this.pushSXY(Math.floor(px / 65536), Math.floor(py / 65536));

    if (last) {
      const mac0 = div * this.DQA + this.DQB;
      this.setMac0(mac0);
      this.setIr0(Math.floor(mac0 / 4096));
    }
  }

  nclip() {
    const [sx0, sy0] = this.sxy(0), [sx1, sy1] = this.sxy(1), [sx2, sy2] = this.sxy(2);
    this.setMac0(sx0 * (sy1 - sy2) + sx1 * (sy2 - sy0) + sx2 * (sy0 - sy1));
  }
  sxy(i) { const w = this.d[12 + i]; return [s16lo(w), s16hi(w)]; }

  avsz3() {
    const v = this.ZSF3 * (this.d[17] + this.d[18] + this.d[19]);
    this.setMac0(v); this.setOtz(Math.floor(v / 4096));
  }
  avsz4() {
    const v = this.ZSF4 * (this.d[16] + this.d[17] + this.d[18] + this.d[19]);
    this.setMac0(v); this.setOtz(Math.floor(v / 4096));
  }
  setOtz(v) { if (v < 0) { v = 0; this.flag |= 1 << 18; } else if (v > 0xffff) { v = 0xffff; this.flag |= 1 << 18; } this.d[7] = v; }

  mvmva(sf, lm, mx, vx, tx) {
    const M = this.pickMatrix(mx);
    const V = this.pickVector(vx);
    const T = this.pickTranslation(tx);
    for (let i = 0; i < 3; i++) {
      let acc = this.ext44(i + 1, T[i] * 0x1000 + M[i * 3] * V[0]);
      if (tx === 2) {
        // hardware bug: with the FC translation, the (FC + first product) sum
        // only IR-saturation-checks (lm=0) and is then thrown away — the MAC
        // keeps just the last two products.
        const t = (sf ? Math.floor(acc / 4096) : acc) | 0;
        if (t < -0x8000 || t > 0x7fff) this.flag |= 1 << (24 - i);
        acc = this.ext44(i + 1, M[i * 3 + 1] * V[1]);
      } else {
        acc = this.ext44(i + 1, acc + M[i * 3 + 1] * V[1]);
      }
      acc = this.ext44(i + 1, acc + M[i * 3 + 2] * V[2]);
      this.setMacIr(i + 1, acc, sf, lm);
    }
  }
  pickMatrix(mx) {
    if (mx === 0) return [this.RT11, this.RT12, this.RT13, this.RT21, this.RT22, this.RT23, this.RT31, this.RT32, this.RT33];
    if (mx === 1) return [this.L11, this.L12, this.L13, this.L21, this.L22, this.L23, this.L31, this.L32, this.L33];
    if (mx === 2) return [this.LR1, this.LR2, this.LR3, this.LG1, this.LG2, this.LG3, this.LB1, this.LB2, this.LB3];
    // mx=3 selects a garbage matrix on real hardware, not zeros: row 1 is
    // built from the RGBC red byte and IR0, rows 2/3 repeat RT13 / RT22
    const r4 = (this.RGBC & 0xff) << 4;
    return [-r4, r4, this.IR0, this.RT13, this.RT13, this.RT13, this.RT22, this.RT22, this.RT22];
  }
  pickVector(vx) {
    if (vx === 0) return [this.VX0, this.VY0, this.VZ0];
    if (vx === 1) return [this.VX1, this.VY1, this.VZ1];
    if (vx === 2) return [this.VX2, this.VY2, this.VZ2];
    return [this.IR1, this.IR2, this.IR3];
  }
  pickTranslation(tx) {
    if (tx === 0) return [this.TRX, this.TRY, this.TRZ];
    if (tx === 1) return [this.RBK, this.GBK, this.BBK];
    if (tx === 2) return [this.RFC, this.GFC, this.BFC];
    return [0, 0, 0];
  }

  sqr(sf, lm) {
    this.setMacIr(1, this.IR1 * this.IR1, sf, lm);
    this.setMacIr(2, this.IR2 * this.IR2, sf, lm);
    this.setMacIr(3, this.IR3 * this.IR3, sf, lm);
  }
  op(sf, lm) {
    const d1 = this.RT11, d2 = this.RT22, d3 = this.RT33;
    // all three rows read the PRE-op IR values (IRs update only at the end)
    const ir1 = this.IR1, ir2 = this.IR2, ir3 = this.IR3;
    this.setMacIr(1, d2 * ir3 - d3 * ir2, sf, lm);
    this.setMacIr(2, d3 * ir1 - d1 * ir3, sf, lm);
    this.setMacIr(3, d1 * ir2 - d2 * ir1, sf, lm);
  }

  // ---- lighting family ---------------------------------------------------
  // These share a shape: light matrix * normal, then color matrix * that, then
  // add background/far color and modulate by the vertex RGB.
  lightVector(v, sf, lm) {
    const nx = this.vx(v), ny = this.vy(v), nz = this.vz(v);
    this.setMacIr(1, this.L11 * nx + this.L12 * ny + this.L13 * nz, sf, lm);
    this.setMacIr(2, this.L21 * nx + this.L22 * ny + this.L23 * nz, sf, lm);
    this.setMacIr(3, this.L31 * nx + this.L32 * ny + this.L33 * nz, sf, lm);
  }
  lightColor(sf, lm) {
    // the IR vector is latched before any row writes back into IR1..3, and
    // BK*0x1000 reaches 2^43 — so each accumulation step needs its own 44-bit
    // overflow check (different steps can overflow in different directions)
    const ir1 = this.IR1, ir2 = this.IR2, ir3 = this.IR3;
    let a = this.ext44(1, this.ext44(1, this.RBK * 0x1000 + this.LR1 * ir1) + this.LR2 * ir2);
    this.setMacIr(1, this.ext44(1, a + this.LR3 * ir3), sf, lm);
    a = this.ext44(2, this.ext44(2, this.GBK * 0x1000 + this.LG1 * ir1) + this.LG2 * ir2);
    this.setMacIr(2, this.ext44(2, a + this.LG3 * ir3), sf, lm);
    a = this.ext44(3, this.ext44(3, this.BBK * 0x1000 + this.LB1 * ir1) + this.LB2 * ir2);
    this.setMacIr(3, this.ext44(3, a + this.LB3 * ir3), sf, lm);
  }
  rgbFromRGBC() { const c = this.RGBC; return [(c & 0xff), (c >> 8) & 0xff, (c >> 16) & 0xff]; }

  ncs(v, sf, lm) {
    this.lightVector(v, sf, lm);
    this.lightColor(sf, lm);
    this.pushColor(this.d[25] >> 4, this.d[26] >> 4, this.d[27] >> 4);
  }
  nccs(v, sf, lm) {
    this.lightVector(v, sf, lm);
    this.lightColor(sf, lm);
    const [r, g, b] = this.rgbFromRGBC();
    this.setMacIr(1, (r * this.IR1) << 4, sf, lm);
    this.setMacIr(2, (g * this.IR2) << 4, sf, lm);
    this.setMacIr(3, (b * this.IR3) << 4, sf, lm);
    this.pushColor(this.d[25] >> 4, this.d[26] >> 4, this.d[27] >> 4);
  }
  ncds(v, sf, lm) {
    this.lightVector(v, sf, lm);
    this.lightColor(sf, lm);
    const [r, g, b] = this.rgbFromRGBC();
    this.depthCue(r * this.IR1, g * this.IR2, b * this.IR3, sf, lm);
  }
  // depth cueing: interpolate the lit color toward the far color by IR0
  depthCue(r, g, b, sf, lm) {
    const macR = (r << 4), macG = (g << 4), macB = (b << 4);
    this.setMac(1, this.RFC * 0x1000 - macR, sf); const fr = this.d[25];
    this.setMac(2, this.GFC * 0x1000 - macG, sf); const fg = this.d[26];
    this.setMac(3, this.BFC * 0x1000 - macB, sf); const fb = this.d[27];
    this.setIrTmp(fr, fg, fb, 0);   // the temporary always saturates with lm=0
    this.setMacIr(1, macR + this.IR0 * this.d[9], sf, lm);
    this.setMacIr(2, macG + this.IR0 * this.d[10], sf, lm);
    this.setMacIr(3, macB + this.IR0 * this.d[11], sf, lm);
    this.pushColor(this.d[25] >> 4, this.d[26] >> 4, this.d[27] >> 4);
  }
  setIrTmp(a, b, c, lm) { this.setIr(1, a, lm); this.setIr(2, b, lm); this.setIr(3, c, lm); }

  cc(sf, lm) {
    this.lightColor(sf, lm);
    const [r, g, b] = this.rgbFromRGBC();
    this.setMacIr(1, (r * this.IR1) << 4, sf, lm);
    this.setMacIr(2, (g * this.IR2) << 4, sf, lm);
    this.setMacIr(3, (b * this.IR3) << 4, sf, lm);
    this.pushColor(this.d[25] >> 4, this.d[26] >> 4, this.d[27] >> 4);
  }
  cdp(sf, lm) {
    this.lightColor(sf, lm);
    const [r, g, b] = this.rgbFromRGBC();
    this.depthCue(r * this.IR1, g * this.IR2, b * this.IR3, sf, lm);
  }
  // DPCS: fade RGBC toward the far color.  DCPL: fade (RGBC * IR) instead.
  dpcs(sf, lm, useIr) {
    const c = this.RGBC;
    let r, g, b;
    if (useIr) {
      const ir1 = this.IR1, ir2 = this.IR2, ir3 = this.IR3;
      r = (c & 0xff) * ir1 * 16; g = ((c >> 8) & 0xff) * ir2 * 16; b = ((c >> 16) & 0xff) * ir3 * 16;
    } else {
      r = (c & 0xff) * 0x10000; g = ((c >> 8) & 0xff) * 0x10000; b = ((c >> 16) & 0xff) * 0x10000;
    }
    this.depthCueFC(r, g, b, sf, lm);
  }
  dpct(sf, lm) {
    // three rounds, each fading the OLDEST color-fifo entry (RGB0), not RGBC
    for (let k = 0; k < 3; k++) {
      const c = this.d[20];
      this.depthCueFC((c & 0xff) * 0x10000, ((c >> 8) & 0xff) * 0x10000, ((c >> 16) & 0xff) * 0x10000, sf, lm);
    }
  }
  intpl(sf, lm) {
    this.depthCueFC(this.IR1 * 0x1000, this.IR2 * 0x1000, this.IR3 * 0x1000, sf, lm);
  }
  // src + IR0*(FC - src), sources given at full MAC scale (color<<16 / IR<<12)
  depthCueFC(srcR, srcG, srcB, sf, lm) {
    const ir0 = this.IR0;
    const t1 = this.fcTerm(1, this.RFC * 0x1000 - srcR, sf);
    const t2 = this.fcTerm(2, this.GFC * 0x1000 - srcG, sf);
    const t3 = this.fcTerm(3, this.BFC * 0x1000 - srcB, sf);
    this.setMacIr(1, srcR + ir0 * t1, sf, lm);
    this.setMacIr(2, srcG + ir0 * t2, sf, lm);
    this.setMacIr(3, srcB + ir0 * t3, sf, lm);
    this.pushColor(this.d[25] >> 4, this.d[26] >> 4, this.d[27] >> 4);
  }
  // the inner far-color difference: 44-bit-check, shift by sf, then saturate
  // to s16 with lm=0 — setting the IR saturation flag when it clips
  fcTerm(i, v, sf) {
    this.checkMac44(i, v);
    let s = (sf ? Math.floor(v / 4096) : v) | 0;
    if (s < -0x8000) { s = -0x8000; this.flag |= 1 << (25 - i); }
    else if (s > 0x7fff) { s = 0x7fff; this.flag |= 1 << (25 - i); }
    return s;
  }

  gpf(sf, lm) {
    this.setMacIr(1, this.IR0 * this.IR1, sf, lm);
    this.setMacIr(2, this.IR0 * this.IR2, sf, lm);
    this.setMacIr(3, this.IR0 * this.IR3, sf, lm);
    this.pushColor(this.d[25] >> 4, this.d[26] >> 4, this.d[27] >> 4);
  }
  gpl(sf, lm) {
    const base1 = sf ? this.d[25] * 4096 : this.d[25];
    const base2 = sf ? this.d[26] * 4096 : this.d[26];
    const base3 = sf ? this.d[27] * 4096 : this.d[27];
    this.setMacIr(1, this.IR0 * this.IR1 + base1, sf, lm);
    this.setMacIr(2, this.IR0 * this.IR2 + base2, sf, lm);
    this.setMacIr(3, this.IR0 * this.IR3 + base3, sf, lm);
    this.pushColor(this.d[25] >> 4, this.d[26] >> 4, this.d[27] >> 4);
  }
}

function clampS16(v) { return v < -0x8000 ? -0x8000 : v > 0x7fff ? 0x7fff : v; }
function clz16(x) { let n = 0; x &= 0xffff; if (x === 0) return 16; while (!(x & 0x8000)) { x <<= 1; n++; } return n; }
// LZCR = number of leading bits that equal the sign bit of LZCS (leading zeros
// for a positive value, leading ones for a negative one). Ranges 1..32.
function leadingCount(x) {
  const sign = (x >>> 31) & 1;
  let n = 0;
  for (let i = 31; i >= 0; i--) { if (((x >>> i) & 1) === sign) n++; else break; }
  return n;
}
