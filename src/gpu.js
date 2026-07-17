// gpu.js — the GPU, as a software rasterizer.
//
// The Game Boy's PPU walked one scanline at a time and could only draw tiles and
// sprites on a fixed grid. The PS1 GPU is a general 2D triangle rasterizer that
// draws into a big 1024x512 pixel chunk of video memory (VRAM). Games build a
// list of drawing commands each frame and hand it to the GPU (usually via DMA);
// the GPU fills triangles, quads, sprites and lines into VRAM, and a rectangle
// of that VRAM is scanned out to the TV.
//
// We mirror the hardware exactly: VRAM is a Uint16Array of 15-bit BGR colors,
// and every primitive writes pixels straight into it — no z-buffer (the PS1 has
// none; games sort back-to-front themselves via the ordering table). That makes
// dithering, semi-transparency, the mask bit and VRAM read-back all explicit and
// debuggable, which is the whole point for learning.
//
// Two register ports:
//   GP0 (0x1F801810 write) — drawing commands + pixel data
//   GP1 (0x1F801814 write) — display control (resolution, scanout position, ...)
//   reads: GPUREAD (0x..810) returns VRAM data; GPUSTAT (0x..814) is status.

import { IRQ } from './interrupts.js';

const VRAM_W = 1024, VRAM_H = 512;

// pack 8-bit r,g,b into a 15-bit BGR555 word (bit15 = mask, left 0 here)
const to555 = (r, g, b) => (((b >> 3) & 0x1f) << 10) | (((g >> 3) & 0x1f) << 5) | ((r >> 3) & 0x1f);
// sign-extend an 11-bit vertex coordinate
const s11 = (v) => ((v & 0x7ff) ^ 0x400) - 0x400;

export class GPU {
  constructor(intc) {
    this.intc = intc;
    this.vram = new Uint16Array(VRAM_W * VRAM_H);

    // GP0 command assembler
    this.fifo = [];
    this.need = 0;
    this.cmd = 0;
    this.mode = 'command';       // 'command' | 'copyIn'
    this.polyline = false;
    this.copy = null;            // active image transfer descriptor
    this.readBuf = null;         // pending VRAM->CPU data

    // drawing state (set by the 0xE1..0xE6 commands)
    this.drawX0 = 0; this.drawY0 = 0; this.drawX1 = VRAM_W - 1; this.drawY1 = VRAM_H - 1;
    this.offX = 0; this.offY = 0;
    this.texPageX = 0; this.texPageY = 0; this.texDepth = 0; this.semiMode = 0;
    this.texWinMaskX = 0; this.texWinMaskY = 0; this.texWinOffX = 0; this.texWinOffY = 0;
    this.dither = false; this.drawToDisplay = true;
    this.forceMask = false; this.checkMask = false;

    // display state
    this.dispX = 0; this.dispY = 0; this.dispEnable = false;
    this.dispW = 320; this.dispH = 240;
    this.gpustat = 0x1c000000;   // ready-to-* bits set so CPU polling loops proceed
  }

  // ---- register interface ------------------------------------------------
  readGP0() {
    if (this.copy && this.mode === 'copyOut') return this.copyOutWord();
    return this.readBuf ?? 0;
  }
  readGP1() {
    // report the ready flags so software never spins waiting on us
    return (this.gpustat | 0x1c000000) >>> 0;
  }

  enterVBlank() { this.frameReady = true; }

  writeGP1(word) {
    const cmd = (word >>> 24) & 0x3f;
    const p = word & 0xffffff;
    switch (cmd) {
      case 0x00: this.reset(); this.dispEnable = false; break;   // reset GPU
      case 0x01: this.fifo = []; this.need = 0; this.mode = 'command'; break; // reset command buffer
      case 0x02: break;                                          // ack IRQ
      case 0x03: this.dispEnable = (p & 1) === 0; break;         // display enable
      case 0x05: this.dispX = p & 0x3ff; this.dispY = (p >> 10) & 0x1ff; break; // scanout start
      case 0x08: this.setDisplayMode(p); break;
      default: break;
    }
  }

  setDisplayMode(p) {
    const hres = [256, 320, 512, 640][p & 3];
    this.dispW = (p & 0x40) ? 368 : hres;
    this.dispH = (p & 0x04) ? 480 : 240;
  }

  // The GP0 port is a stream: a command word tells us how many parameter words
  // follow; we buffer until we have them all, then draw.
  writeGP0(word) {
    word >>>= 0;
    if (this.mode === 'copyIn') { this.copyInWord(word); return; }

    this.fifo.push(word);
    if (this.fifo.length === 1) {
      this.cmd = word >>> 24;
      this.need = this.gp0Length(word);
      this.polyline = (this.cmd & 0xf8) === 0x48 || (this.cmd & 0xf8) === 0x58;
    }

    if (this.polyline) {
      // polylines run until a terminator word appears (after the first 2 words)
      if (this.fifo.length >= 3 && (word & 0xf000f000) === 0x50005000) {
        this.fifo.pop(); this.execPolyline(); this.resetCmd();
      }
      return;
    }
    if (this.fifo.length >= this.need) { this.execute(); this.resetCmd(); }
  }

  resetCmd() { this.fifo = []; this.need = 0; this.polyline = false; }

  gp0Length(word) {
    const cmd = word >>> 24;
    const hi = cmd & 0xe0;
    if (cmd === 0x02) return 3;               // fill rectangle
    if (hi === 0x20) {                        // polygon
      const verts = (cmd & 0x08) ? 4 : 3;
      const tex = (cmd & 0x04) ? 1 : 0;
      const gou = (cmd & 0x10) ? 1 : 0;
      return 1 + verts * (1 + tex) + (gou ? verts - 1 : 0);
    }
    if (hi === 0x40) {                        // line
      if (cmd & 0x08) return 99;              // polyline (variable; handled above)
      return (cmd & 0x10) ? 4 : 3;
    }
    if (hi === 0x60) {                        // rectangle / sprite
      const tex = (cmd & 0x04) ? 1 : 0;
      const size = (cmd >> 27) & 3;
      return 2 + tex + (size === 0 ? 1 : 0);
    }
    if (hi === 0x80) return 4;                // VRAM->VRAM
    if (hi === 0xa0) return 3;                // CPU->VRAM header
    if (hi === 0xc0) return 3;                // VRAM->CPU header
    return 1;                                 // settings / nop
  }

  // ---- dispatch ----------------------------------------------------------
  execute() {
    const cmd = this.cmd, hi = cmd & 0xe0;
    if (cmd === 0x02) return this.fillRect();
    if (hi === 0x20) return this.drawPolygon();
    if (hi === 0x40) return this.drawLine();
    if (hi === 0x60) return this.drawRect();
    if (hi === 0x80) return this.copyVramToVram();
    if (hi === 0xa0) return this.startCopyIn();
    if (hi === 0xc0) return this.startCopyOut();
    if (hi === 0xe0) return this.setState();
  }

  setState() {
    const w = this.fifo[0];
    const p = w & 0xffffff;
    switch (this.cmd) {
      case 0xe1: // draw mode / texpage
        this.texPageX = (p & 0xf) * 64;
        this.texPageY = ((p >> 4) & 1) * 256;
        this.semiMode = (p >> 5) & 3;
        this.texDepth = (p >> 7) & 3;
        this.dither = ((p >> 9) & 1) !== 0;
        this.drawToDisplay = ((p >> 10) & 1) !== 0;
        break;
      case 0xe2: // texture window
        this.texWinMaskX = (p & 0x1f) * 8;
        this.texWinMaskY = ((p >> 5) & 0x1f) * 8;
        this.texWinOffX = ((p >> 10) & 0x1f) * 8;
        this.texWinOffY = ((p >> 15) & 0x1f) * 8;
        break;
      case 0xe3: // draw area top-left
        this.drawX0 = p & 0x3ff; this.drawY0 = (p >> 10) & 0x1ff; break;
      case 0xe4: // draw area bottom-right
        this.drawX1 = p & 0x3ff; this.drawY1 = (p >> 10) & 0x1ff; break;
      case 0xe5: // drawing offset (signed 11-bit)
        this.offX = s11(p & 0x7ff); this.offY = s11((p >> 11) & 0x7ff); break;
      case 0xe6: // mask bit setting
        this.forceMask = (p & 1) !== 0; this.checkMask = (p & 2) !== 0; break;
    }
  }

  // ---- VRAM pixel helpers ------------------------------------------------
  vget(x, y) { return this.vram[(y & 511) * VRAM_W + (x & 1023)]; }
  vput(x, y, color) {
    if (x < this.drawX0 || x > this.drawX1 || y < this.drawY0 || y > this.drawY1) return;
    const i = (y & 511) * VRAM_W + (x & 1023);
    if (this.checkMask && (this.vram[i] & 0x8000)) return;
    this.vram[i] = this.forceMask ? (color | 0x8000) : color;
  }

  // ---- fill rectangle (ignores draw area, no blending, no mask) ----------
  fillRect() {
    const color = to555(this.fifo[0] & 0xff, (this.fifo[0] >> 8) & 0xff, (this.fifo[0] >> 16) & 0xff);
    const x = this.fifo[1] & 0x3f0;               // aligned to 16
    const y = (this.fifo[1] >> 16) & 0x1ff;
    const w = ((this.fifo[2] & 0x3ff) + 0xf) & ~0xf;
    const h = (this.fifo[2] >> 16) & 0x1ff;
    for (let dy = 0; dy < h; dy++)
      for (let dx = 0; dx < w; dx++)
        this.vram[((y + dy) & 511) * VRAM_W + ((x + dx) & 1023)] = color;
  }

  // ---- polygons ----------------------------------------------------------
  drawPolygon() {
    const cmd = this.cmd;
    const verts = (cmd & 0x08) ? 4 : 3;
    const tex = (cmd & 0x04) !== 0;
    const gou = (cmd & 0x10) !== 0;
    const semi = (cmd & 0x02) !== 0;
    const raw = (cmd & 0x01) !== 0;

    const V = [];
    let idx = 0;
    let clut = 0, tpage = 0;
    const firstColor = this.fifo[idx] & 0xffffff;
    for (let v = 0; v < verts; v++) {
      let color = firstColor;
      if (gou) { color = this.fifo[idx] & 0xffffff; idx++; }
      else if (v === 0) idx++;                     // flat: color word consumed once
      const xy = this.fifo[idx++];
      let u = 0, w = 0;
      if (tex) {
        const t = this.fifo[idx++];
        u = t & 0xff; w = (t >> 8) & 0xff;
        if (v === 0) clut = (t >> 16) & 0xffff;
        if (v === 1) tpage = (t >> 16) & 0xffff;
      }
      V.push({
        x: s11(xy & 0xffff) + this.offX,
        y: s11((xy >> 16) & 0xffff) + this.offY,
        r: color & 0xff, g: (color >> 8) & 0xff, b: (color >> 16) & 0xff,
        u, v: w,
      });
    }
    if (tex) this.applyTexpage(tpage);

    const opts = { tex, gou, semi, raw, clut };
    this.fillTriangle(V[0], V[1], V[2], opts);
    if (verts === 4) this.fillTriangle(V[1], V[2], V[3], opts);
  }

  applyTexpage(tpage) {
    this.texPageX = (tpage & 0xf) * 64;
    this.texPageY = ((tpage >> 4) & 1) * 256;
    this.semiMode = (tpage >> 5) & 3;
    this.texDepth = (tpage >> 7) & 3;
  }

  fillTriangle(a, b, c, o) {
    // Hardware size rejection: polygons spanning >1023 horizontally or >511
    // vertically are NOT drawn. Games depend on this — the GTE clamps
    // off-screen vertices to ±0x3FF and the resulting giant triangles are
    // expected to vanish here, not smear across the screen.
    if (Math.max(a.x, b.x, c.x) - Math.min(a.x, b.x, c.x) >= 1024) return;
    if (Math.max(a.y, b.y, c.y) - Math.min(a.y, b.y, c.y) >= 512) return;

    // signed area * 2; skip degenerate. Negative area => clockwise winding.
    let area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
    if (area === 0) return;
    if (area < 0) { const t = b; b = c; c = t; area = -area; }

    const minX = Math.max(this.drawX0, Math.min(a.x, b.x, c.x));
    const maxX = Math.min(this.drawX1, Math.max(a.x, b.x, c.x));
    const minY = Math.max(this.drawY0, Math.min(a.y, b.y, c.y));
    const maxY = Math.min(this.drawY1, Math.max(a.y, b.y, c.y));
    if (minX > maxX || minY > maxY) return;

    // The three edge functions are linear in x and y, so instead of recomputing
    // them per pixel we evaluate them once at (minX,minY) and step by constant
    // deltas — 3 integer adds per pixel instead of 6 multiplies.
    const dw0dx = b.y - c.y, dw0dy = c.x - b.x;
    const dw1dx = c.y - a.y, dw1dy = a.x - c.x;
    const dw2dx = a.y - b.y, dw2dy = b.x - a.x;
    let w0row = (b.x - minX) * (c.y - minY) - (c.x - minX) * (b.y - minY);
    let w1row = (c.x - minX) * (a.y - minY) - (a.x - minX) * (c.y - minY);
    let w2row = (a.x - minX) * (b.y - minY) - (b.x - minX) * (a.y - minY);

    const inv = 1 / area; // multiply by the reciprocal instead of dividing per pixel
    const clutX = (o.clut & 0x3f) * 16, clutY = (o.clut >> 6) & 0x1ff;
    const gou = o.gou, tex = o.tex, semi = o.semi, raw = o.raw;
    // hoisted per-pixel write state: the loop bounds already clamp to the draw
    // area, so the plot below skips vput's redundant bounds check
    const vram = this.vram, checkMask = this.checkMask, maskOr = this.forceMask ? 0x8000 : 0;

    for (let y = minY; y <= maxY; y++) {
      let w0 = w0row, w1 = w1row, w2 = w2row;
      for (let x = minX; x <= maxX; x++) {
        // inside test: all three non-negative (OR of int32s is negative if any is)
        if ((w0 | w1 | w2) >= 0) {
          let r, g, bl;
          if (gou) {
            r = (w0 * a.r + w1 * b.r + w2 * c.r) * inv;
            g = (w0 * a.g + w1 * b.g + w2 * c.g) * inv;
            bl = (w0 * a.b + w1 * b.b + w2 * c.b) * inv;
          } else { r = a.r; g = a.g; bl = a.b; }

          let color;
          if (tex) {
            const u = ((w0 * a.u + w1 * b.u + w2 * c.u) * inv) & 0xff;
            const v = ((w0 * a.v + w1 * b.v + w2 * c.v) * inv) & 0xff;
            const texel = this.sampleTexture(u, v, clutX, clutY);
            if (texel === 0) { w0 += dw0dx; w1 += dw1dx; w2 += dw2dx; continue; } // color 0 = transparent
            if (raw) { color = texel; }
            else {                                 // modulate texture by vertex color
              const tr = (texel & 0x1f) << 3, tg = ((texel >> 5) & 0x1f) << 3, tb = ((texel >> 10) & 0x1f) << 3;
              color = to555(Math.min(255, tr * r / 128), Math.min(255, tg * g / 128), Math.min(255, tb * bl / 128));
            }
            if (semi && (texel & 0x8000)) color = this.blend(this.vget(x, y), color);
          } else {
            if (this.dither) { const d = DITHER[(y & 3) * 4 + (x & 3)]; r = clamp(r + d); g = clamp(g + d); bl = clamp(bl + d); }
            color = to555(r, g, bl);
            if (semi) color = this.blend(this.vget(x, y), color);
          }
          const idx = (y & 511) * 1024 + (x & 1023);
          if (!checkMask || (vram[idx] & 0x8000) === 0) vram[idx] = color | maskOr;
        }
        w0 += dw0dx; w1 += dw1dx; w2 += dw2dx;
      }
      w0row += dw0dy; w1row += dw1dy; w2row += dw2dy;
    }
  }

  sampleTexture(u, v, clutX, clutY) {
    u = (u & ~this.texWinMaskX) | (this.texWinOffX & this.texWinMaskX);
    v = (v & ~this.texWinMaskY) | (this.texWinOffY & this.texWinMaskY);
    if (this.texDepth === 0) {        // 4-bit CLUT
      const word = this.vget(this.texPageX + (u >> 2), this.texPageY + v);
      const idx = (word >> ((u & 3) * 4)) & 0xf;
      return this.vget(clutX + idx, clutY);
    }
    if (this.texDepth === 1) {        // 8-bit CLUT
      const word = this.vget(this.texPageX + (u >> 1), this.texPageY + v);
      const idx = (word >> ((u & 1) * 8)) & 0xff;
      return this.vget(clutX + idx, clutY);
    }
    return this.vget(this.texPageX + u, this.texPageY + v); // 15-bit direct
  }

  // 4 semi-transparency modes: B+F/2, B+F, B-F, B+F/4
  blend(back, front) {
    const br = back & 0x1f, bg = (back >> 5) & 0x1f, bb = (back >> 10) & 0x1f;
    const fr = front & 0x1f, fg = (front >> 5) & 0x1f, fb = (front >> 10) & 0x1f;
    let r, g, b;
    switch (this.semiMode) {
      case 0: r = (br + fr) >> 1; g = (bg + fg) >> 1; b = (bb + fb) >> 1; break;
      case 1: r = br + fr; g = bg + fg; b = bb + fb; break;
      case 2: r = br - fr; g = bg - fg; b = bb - fb; break;
      case 3: r = br + (fr >> 2); g = bg + (fg >> 2); b = bb + (fb >> 2); break;
    }
    r = r < 0 ? 0 : r > 31 ? 31 : r; g = g < 0 ? 0 : g > 31 ? 31 : g; b = b < 0 ? 0 : b > 31 ? 31 : b;
    return (b << 10) | (g << 5) | r;
  }

  // ---- rectangles / sprites ----------------------------------------------
  drawRect() {
    const cmd = this.cmd;
    const tex = (cmd & 0x04) !== 0;
    const semi = (cmd & 0x02) !== 0;
    const raw = (cmd & 0x01) !== 0;
    const size = (cmd >> 27) & 3;
    let i = 0;
    const color = this.fifo[i++] & 0xffffff;
    const xy = this.fifo[i++];
    let x = s11(xy & 0xffff) + this.offX, y = s11((xy >> 16) & 0xffff) + this.offY;
    let u0 = 0, v0 = 0, clut = 0;
    if (tex) { const t = this.fifo[i++]; u0 = t & 0xff; v0 = (t >> 8) & 0xff; clut = (t >> 16) & 0xffff; }
    let w, h;
    if (size === 0) { const wh = this.fifo[i++]; w = wh & 0xffff; h = (wh >> 16) & 0xffff; }
    else { w = h = [0, 1, 8, 16][size]; }

    const r = color & 0xff, g = (color >> 8) & 0xff, b = (color >> 16) & 0xff;
    const clutX = (clut & 0x3f) * 16, clutY = (clut >> 6) & 0x1ff;
    for (let dy = 0; dy < h; dy++) {
      for (let dx = 0; dx < w; dx++) {
        let out;
        if (tex) {
          const texel = this.sampleTexture((u0 + dx) & 0xff, (v0 + dy) & 0xff, clutX, clutY);
          if (texel === 0) continue;
          if (raw) out = texel;
          else {
            const tr = (texel & 0x1f) << 3, tg = ((texel >> 5) & 0x1f) << 3, tb = ((texel >> 10) & 0x1f) << 3;
            out = to555(Math.min(255, tr * r / 128), Math.min(255, tg * g / 128), Math.min(255, tb * b / 128));
          }
          if (semi && (texel & 0x8000)) out = this.blend(this.vget(x + dx, y + dy), out);
        } else {
          out = to555(r, g, b);
          if (semi) out = this.blend(this.vget(x + dx, y + dy), out);
        }
        this.vput(x + dx, y + dy, out);
      }
    }
  }

  // ---- lines -------------------------------------------------------------
  drawLine() {
    const gou = (this.cmd & 0x10) !== 0;
    const c0 = this.fifo[0] & 0xffffff;
    const p0 = this.fifo[1];
    const c1 = gou ? this.fifo[2] & 0xffffff : c0;
    const p1 = gou ? this.fifo[3] : this.fifo[2];
    this.line(p0, p1, c0, c1);
  }
  execPolyline() {
    const gou = (this.cmd & 0x10) !== 0;
    let i = 0;
    let color = this.fifo[i] & 0xffffff;
    if (gou) i++; else i++;
    let prevXY = this.fifo[i++], prevC = color;
    while (i < this.fifo.length) {
      let c = prevC;
      if (gou) { c = this.fifo[i++] & 0xffffff; }
      const xy = this.fifo[i++];
      this.line(prevXY, xy, prevC, c);
      prevXY = xy; prevC = c;
    }
  }
  line(p0, p1, c0, c1) {
    let x0 = s11(p0 & 0xffff) + this.offX, y0 = s11((p0 >> 16) & 0xffff) + this.offY;
    let x1 = s11(p1 & 0xffff) + this.offX, y1 = s11((p1 >> 16) & 0xffff) + this.offY;
    if (Math.abs(x1 - x0) >= 1024 || Math.abs(y1 - y0) >= 512) return; // hw size rejection
    const dx = Math.abs(x1 - x0), dy = Math.abs(y1 - y0);
    const sx = x0 < x1 ? 1 : -1, sy = y0 < y1 ? 1 : -1;
    let err = dx - dy;
    const steps = Math.max(dx, dy) || 1;
    let n = 0;
    for (;;) {
      const t = n / steps;
      const r = (c0 & 0xff) + ((c1 & 0xff) - (c0 & 0xff)) * t;
      const g = ((c0 >> 8) & 0xff) + (((c1 >> 8) & 0xff) - ((c0 >> 8) & 0xff)) * t;
      const b = ((c0 >> 16) & 0xff) + (((c1 >> 16) & 0xff) - ((c0 >> 16) & 0xff)) * t;
      this.vput(x0, y0, to555(r, g, b));
      if (x0 === x1 && y0 === y1) break;
      const e2 = 2 * err;
      if (e2 > -dy) { err -= dy; x0 += sx; }
      if (e2 < dx) { err += dx; y0 += sy; }
      n++;
    }
  }

  // ---- VRAM transfers ----------------------------------------------------
  copyVramToVram() {
    const src = this.fifo[1], dst = this.fifo[2], wh = this.fifo[3];
    const sx = src & 0x3ff, sy = (src >> 16) & 0x1ff;
    const dx = dst & 0x3ff, dy = (dst >> 16) & 0x1ff;
    let w = wh & 0xffff, h = (wh >> 16) & 0xffff;
    w = w === 0 ? 1024 : w; h = h === 0 ? 512 : h;
    const tmp = new Uint16Array(w * h);
    for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) tmp[y * w + x] = this.vget(sx + x, sy + y);
    for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) this.vram[((dy + y) & 511) * VRAM_W + ((dx + x) & 1023)] = tmp[y * w + x];
  }

  startCopyIn() {
    const dst = this.fifo[1], wh = this.fifo[2];
    let w = wh & 0xffff, h = (wh >> 16) & 0xffff;
    w = w === 0 ? 1024 : w; h = h === 0 ? 512 : h;
    this.copy = { x: dst & 0x3ff, y: (dst >> 16) & 0x1ff, w, h, px: 0, py: 0 };
    this.mode = 'copyIn';
  }
  copyInWord(word) {
    this.putCopyPixel(word & 0xffff);
    this.putCopyPixel((word >> 16) & 0xffff);
    if (this.copy.py >= this.copy.h) { this.mode = 'command'; this.copy = null; }
  }
  putCopyPixel(px) {
    const c = this.copy;
    if (c.py >= c.h) return;
    this.vram[((c.y + c.py) & 511) * VRAM_W + ((c.x + c.px) & 1023)] = px;
    if (++c.px >= c.w) { c.px = 0; c.py++; }
  }

  startCopyOut() {
    const src = this.fifo[1], wh = this.fifo[2];
    let w = wh & 0xffff, h = (wh >> 16) & 0xffff;
    w = w === 0 ? 1024 : w; h = h === 0 ? 512 : h;
    this.copy = { x: src & 0x3ff, y: (src >> 16) & 0x1ff, w, h, px: 0, py: 0 };
    this.mode = 'copyOut';
  }
  copyOutWord() {
    const c = this.copy;
    const lo = this.vget(c.x + c.px, c.y + c.py); c.px = (c.px + 1) % c.w; if (c.px === 0) c.py++;
    const hi = this.vget(c.x + c.px, c.y + c.py); c.px = (c.px + 1) % c.w; if (c.px === 0) c.py++;
    if (c.py >= c.h) { this.mode = 'command'; }
    return ((hi << 16) | lo) >>> 0;
  }
  readGP0Data() { return this.copyOutWord(); }

  reset() {
    this.fifo = []; this.need = 0; this.mode = 'command'; this.copy = null;
  }

  // ---- present: convert the displayed VRAM window to RGBA for a canvas ----
  getRGBA() {
    const w = this.dispW, h = this.dispH;
    // reuse the buffer across frames — allocating ~700 KB per frame is GC churn
    if (!this._rgba || this._rgba.length !== w * h * 4) this._rgba = new Uint8ClampedArray(w * h * 4);
    const out = this._rgba;
    for (let y = 0; y < h; y++) {
      for (let x = 0; x < w; x++) {
        const px = this.vget(this.dispX + x, this.dispY + y);
        const i = (y * w + x) * 4;
        out[i] = (px & 0x1f) << 3;
        out[i + 1] = ((px >> 5) & 0x1f) << 3;
        out[i + 2] = ((px >> 10) & 0x1f) << 3;
        out[i + 3] = 255;
      }
    }
    return { data: out, width: w, height: h };
  }
}

const clamp = (v) => (v < 0 ? 0 : v > 255 ? 255 : v);
// 4x4 ordered dither offsets used by the PS1 (values added before 5-bit truncation)
const DITHER = [-4, 0, -3, 1, 2, -2, 3, -1, -3, 1, -4, 0, 3, -1, 2, -2];
