//! The GPU, as a software rasterizer. Port of `src/gpu.js`.
//!
//! A general 2D triangle rasterizer drawing into a 1024x512 chunk of VRAM (a
//! `[u16]` of 15-bit BGR555 colors). Games build a list of drawing commands each
//! frame and hand it to GP0 (usually via DMA); a rectangle of VRAM is scanned
//! out to the TV.
//!
//! Porting note: the JS uses `Number` (f64) for the barycentric interpolation
//! and color modulation, so this port uses `f64` identically — IEEE-754 doubles
//! produce bit-identical results — and truncates to int exactly where the JS
//! `>>` / `& 0xff` coerce. JS quirks are preserved verbatim so output matches
//! the reference (e.g. sprite `size` derives from the command byte and is thus
//! always 0).

pub const VRAM_W: usize = 1024;
pub const VRAM_H: usize = 512;

/// pack r,g,b (0..255, truncated toward zero from f64) into a 15-bit BGR555 word
#[inline]
fn to555(r: f64, g: f64, b: f64) -> u16 {
    ((((b as i32) >> 3) & 0x1f) << 10 | (((g as i32) >> 3) & 0x1f) << 5 | ((r as i32) >> 3) & 0x1f)
        as u16
}
/// sign-extend an 11-bit vertex coordinate
#[inline]
fn s11(v: u32) -> i32 {
    (((v & 0x7ff) ^ 0x400) as i32) - 0x400
}
#[inline]
fn clampf(v: f64) -> f64 {
    if v < 0.0 {
        0.0
    } else if v > 255.0 {
        255.0
    } else {
        v
    }
}
// 4x4 ordered dither offsets (added before 5-bit truncation)
const DITHER: [i32; 16] = [-4, 0, -3, 1, 2, -2, 3, -1, -3, 1, -4, 0, 3, -1, 2, -2];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Command,
    CopyIn,
    CopyOut,
}

#[derive(Clone, Copy)]
struct CopyState {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    px: i32,
    py: i32,
}

#[derive(Clone, Copy)]
struct Vertex {
    x: i32,
    y: i32,
    r: i32,
    g: i32,
    b: i32,
    u: i32,
    v: i32,
}

#[derive(Clone, Copy)]
struct PolyOpts {
    tex: bool,
    gou: bool,
    semi: bool,
    raw: bool,
    clut: u32,
}

/// An RGBA framebuffer of the displayed VRAM window (for the native shell).
pub struct Frame {
    pub data: Vec<u8>,
    pub width: usize,
    pub height: usize,
}

/// A captured GPU vertex (VRAM-space position, PSX vertex color channels, and
/// texture coords), for the hardware renderer to rasterize on the GPU.
#[derive(Clone, Copy)]
pub struct HwVert {
    pub x: i32,
    pub y: i32,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub u: i32,
    pub v: i32,
}

/// Per-primitive texture state captured for a textured triangle: everything the
/// fragment shader needs to sample VRAM and do the CLUT (palette) lookup.
#[derive(Clone, Copy)]
pub struct TexParams {
    pub texpage: [i32; 2],  // texture page origin in VRAM (x, y)
    pub clut: [i32; 2],     // CLUT origin in VRAM (x, y)
    pub win_mask: [i32; 2], // texture-window mask (x, y)
    pub win_off: [i32; 2],  // texture-window offset (x, y)
    pub depth: u32,         // 0 = 4-bit CLUT, 1 = 8-bit CLUT, 2/3 = 15-bit direct
    pub raw: bool,          // texture shown as-is (no vertex-color modulation)
}

/// A captured VRAM operation, recorded in submission order when `Gpu::capture`
/// is on. Besides the drawn primitives (Fill/Tri), the operations that write
/// VRAM directly — CPU→VRAM uploads and VRAM→VRAM copies — are captured too, so
/// a backend can maintain VRAM entirely on the GPU. `semi`/`semi_mode` select
/// the blend equation (0..3).
#[derive(Clone)]
pub enum HwPrim {
    Fill { x: i32, y: i32, w: i32, h: i32, r: u8, g: u8, b: u8 },
    Tri { v: [HwVert; 3], clip: [i32; 4], tex: Option<TexParams>, semi: bool, semi_mode: u32 },
    /// CPU→VRAM transfer: `data` is `w*h` 16-bit words, row-major.
    Upload { x: i32, y: i32, w: i32, h: i32, data: Vec<u16> },
    /// VRAM→VRAM copy.
    Copy { sx: i32, sy: i32, dx: i32, dy: i32, w: i32, h: i32 },
}

pub struct Gpu {
    vram: Box<[u16]>,

    // GP0 command assembler
    fifo: Vec<u32>,
    need: usize,
    cmd: u32,
    mode: Mode,
    polyline: bool,
    copy: Option<CopyState>,
    read_buf: Option<u32>,

    // drawing state (0xE1..0xE6)
    draw_x0: i32,
    draw_y0: i32,
    draw_x1: i32,
    draw_y1: i32,
    off_x: i32,
    off_y: i32,
    tex_page_x: i32,
    tex_page_y: i32,
    tex_depth: u32,
    semi_mode: u32,
    tex_win_mask_x: i32,
    tex_win_mask_y: i32,
    tex_win_off_x: i32,
    tex_win_off_y: i32,
    dither: bool,
    draw_to_display: bool,
    force_mask: bool,
    check_mask: bool,

    // display state
    disp_x: i32,
    disp_y: i32,
    disp_enable: bool,
    disp_w: usize,
    disp_h: usize,
    gpustat: u32,

    pub frame_ready: bool,

    /// When true, drawing primitives are recorded into `prims` for the hardware
    /// renderer (the software rasterizer still runs, as the correctness oracle).
    pub capture: bool,
    pub prims: Vec<HwPrim>,
    cap_upload: Vec<u16>, // in-progress CPU→VRAM transfer pixels (row-major)
}

impl Default for Gpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Gpu {
    pub fn new() -> Self {
        Gpu {
            vram: vec![0u16; VRAM_W * VRAM_H].into_boxed_slice(),
            fifo: Vec::new(),
            need: 0,
            cmd: 0,
            mode: Mode::Command,
            polyline: false,
            copy: None,
            read_buf: None,
            draw_x0: 0,
            draw_y0: 0,
            draw_x1: (VRAM_W - 1) as i32,
            draw_y1: (VRAM_H - 1) as i32,
            off_x: 0,
            off_y: 0,
            tex_page_x: 0,
            tex_page_y: 0,
            tex_depth: 0,
            semi_mode: 0,
            tex_win_mask_x: 0,
            tex_win_mask_y: 0,
            tex_win_off_x: 0,
            tex_win_off_y: 0,
            dither: false,
            draw_to_display: true,
            force_mask: false,
            check_mask: false,
            disp_x: 0,
            disp_y: 0,
            disp_enable: false,
            disp_w: 320,
            disp_h: 240,
            gpustat: 0x1c00_0000,
            frame_ready: false,
            capture: false,
            prims: Vec::new(),
            cap_upload: Vec::new(),
        }
    }

    /// The displayed VRAM window as [x, y, w, h].
    pub fn display_rect(&self) -> [i32; 4] {
        [self.disp_x, self.disp_y, self.disp_w as i32, self.disp_h as i32]
    }

    // ---- register interface ------------------------------------------------
    pub fn read_gp0(&mut self) -> u32 {
        if self.copy.is_some() && self.mode == Mode::CopyOut {
            return self.copy_out_word();
        }
        self.read_buf.unwrap_or(0)
    }
    pub fn read_gp1(&mut self) -> u32 {
        self.gpustat | 0x1c00_0000
    }

    pub fn enter_vblank(&mut self) {
        self.frame_ready = true;
    }

    pub fn write_gp1(&mut self, word: u32) {
        let cmd = (word >> 24) & 0x3f;
        let p = word & 0xff_ffff;
        match cmd {
            0x00 => {
                self.reset();
                self.disp_enable = false;
            }
            0x01 => {
                self.fifo.clear();
                self.need = 0;
                self.mode = Mode::Command;
            }
            0x02 => {} // ack IRQ
            0x03 => self.disp_enable = (p & 1) == 0,
            0x05 => {
                self.disp_x = (p & 0x3ff) as i32;
                self.disp_y = ((p >> 10) & 0x1ff) as i32;
            }
            0x08 => self.set_display_mode(p),
            _ => {}
        }
    }

    fn set_display_mode(&mut self, p: u32) {
        let hres = [256usize, 320, 512, 640][(p & 3) as usize];
        self.disp_w = if p & 0x40 != 0 { 368 } else { hres };
        self.disp_h = if p & 0x04 != 0 { 480 } else { 240 };
    }

    // The GP0 port is a stream: a command word says how many parameter words
    // follow; buffer until we have them all, then draw.
    pub fn write_gp0(&mut self, word: u32) {
        if self.mode == Mode::CopyIn {
            self.copy_in_word(word);
            return;
        }

        self.fifo.push(word);
        if self.fifo.len() == 1 {
            self.cmd = word >> 24;
            self.need = self.gp0_length(word);
            self.polyline = (self.cmd & 0xf8) == 0x48 || (self.cmd & 0xf8) == 0x58;
        }

        if self.polyline {
            if self.fifo.len() >= 3 && (word & 0xf000_f000) == 0x5000_5000 {
                self.fifo.pop();
                self.exec_polyline();
                self.reset_cmd();
            }
            return;
        }
        if self.fifo.len() >= self.need {
            self.execute_cmd();
            self.reset_cmd();
        }
    }

    fn reset_cmd(&mut self) {
        self.fifo.clear();
        self.need = 0;
        self.polyline = false;
    }

    fn gp0_length(&self, word: u32) -> usize {
        let cmd = word >> 24;
        let hi = cmd & 0xe0;
        if cmd == 0x02 {
            return 3; // fill rectangle
        }
        if hi == 0x20 {
            // polygon
            let verts = if cmd & 0x08 != 0 { 4 } else { 3 };
            let tex = if cmd & 0x04 != 0 { 1 } else { 0 };
            let gou = if cmd & 0x10 != 0 { 1 } else { 0 };
            return 1 + verts * (1 + tex) + if gou != 0 { verts - 1 } else { 0 };
        }
        if hi == 0x40 {
            // line
            if cmd & 0x08 != 0 {
                return 99; // polyline (variable; handled separately)
            }
            return if cmd & 0x10 != 0 { 4 } else { 3 };
        }
        if hi == 0x60 {
            // rectangle / sprite
            let tex = if cmd & 0x04 != 0 { 1 } else { 0 };
            let size = (cmd >> 27) & 3;
            return 2 + tex + if size == 0 { 1 } else { 0 };
        }
        if hi == 0x80 {
            return 4; // VRAM->VRAM
        }
        if hi == 0xa0 {
            return 3; // CPU->VRAM header
        }
        if hi == 0xc0 {
            return 3; // VRAM->CPU header
        }
        1 // settings / nop
    }

    // ---- dispatch ----------------------------------------------------------
    fn execute_cmd(&mut self) {
        let cmd = self.cmd;
        let hi = cmd & 0xe0;
        if cmd == 0x02 {
            self.fill_rect();
            return;
        }
        match hi {
            0x20 => self.draw_polygon(),
            0x40 => self.draw_line(),
            0x60 => self.draw_rect(),
            0x80 => self.copy_vram_to_vram(),
            0xa0 => self.start_copy_in(),
            0xc0 => self.start_copy_out(),
            0xe0 => self.set_state(),
            _ => {}
        }
    }

    fn set_state(&mut self) {
        let w = self.fifo[0];
        let p = w & 0xff_ffff;
        match self.cmd {
            0xe1 => {
                // draw mode / texpage
                self.tex_page_x = ((p & 0xf) * 64) as i32;
                self.tex_page_y = (((p >> 4) & 1) * 256) as i32;
                self.semi_mode = (p >> 5) & 3;
                self.tex_depth = (p >> 7) & 3;
                self.dither = ((p >> 9) & 1) != 0;
                self.draw_to_display = ((p >> 10) & 1) != 0;
            }
            0xe2 => {
                // texture window
                self.tex_win_mask_x = ((p & 0x1f) * 8) as i32;
                self.tex_win_mask_y = (((p >> 5) & 0x1f) * 8) as i32;
                self.tex_win_off_x = (((p >> 10) & 0x1f) * 8) as i32;
                self.tex_win_off_y = (((p >> 15) & 0x1f) * 8) as i32;
            }
            0xe3 => {
                self.draw_x0 = (p & 0x3ff) as i32;
                self.draw_y0 = ((p >> 10) & 0x1ff) as i32;
            }
            0xe4 => {
                self.draw_x1 = (p & 0x3ff) as i32;
                self.draw_y1 = ((p >> 10) & 0x1ff) as i32;
            }
            0xe5 => {
                self.off_x = s11(p & 0x7ff);
                self.off_y = s11((p >> 11) & 0x7ff);
            }
            0xe6 => {
                self.force_mask = (p & 1) != 0;
                self.check_mask = (p & 2) != 0;
            }
            _ => {}
        }
    }

    // ---- VRAM pixel helpers ------------------------------------------------
    #[inline]
    fn vget(&self, x: i32, y: i32) -> u16 {
        self.vram[((y & 511) as usize) * VRAM_W + (x & 1023) as usize]
    }
    #[inline]
    fn vput(&mut self, x: i32, y: i32, color: u16) {
        if x < self.draw_x0 || x > self.draw_x1 || y < self.draw_y0 || y > self.draw_y1 {
            return;
        }
        let i = ((y & 511) as usize) * VRAM_W + (x & 1023) as usize;
        if self.check_mask && (self.vram[i] & 0x8000) != 0 {
            return;
        }
        self.vram[i] = if self.force_mask { color | 0x8000 } else { color };
    }

    // ---- fill rectangle (ignores draw area, no blending, no mask) ----------
    fn fill_rect(&mut self) {
        let f0 = self.fifo[0];
        let color = to555((f0 & 0xff) as f64, ((f0 >> 8) & 0xff) as f64, ((f0 >> 16) & 0xff) as f64);
        let x = (self.fifo[1] & 0x3f0) as i32;
        let y = ((self.fifo[1] >> 16) & 0x1ff) as i32;
        let w = (((self.fifo[2] & 0x3ff) + 0xf) & !0xf) as i32;
        let h = ((self.fifo[2] >> 16) & 0x1ff) as i32;
        if self.capture {
            self.prims.push(HwPrim::Fill {
                x,
                y,
                w,
                h,
                r: (f0 & 0xff) as u8,
                g: ((f0 >> 8) & 0xff) as u8,
                b: ((f0 >> 16) & 0xff) as u8,
            });
        }
        for dy in 0..h {
            for dx in 0..w {
                let idx = (((y + dy) & 511) as usize) * VRAM_W + (((x + dx) & 1023) as usize);
                self.vram[idx] = color;
            }
        }
    }

    // ---- polygons ----------------------------------------------------------
    fn draw_polygon(&mut self) {
        let cmd = self.cmd;
        let verts = if cmd & 0x08 != 0 { 4 } else { 3 };
        let tex = cmd & 0x04 != 0;
        let gou = cmd & 0x10 != 0;
        let semi = cmd & 0x02 != 0;
        let raw = cmd & 0x01 != 0;

        let mut vlist: Vec<Vertex> = Vec::with_capacity(verts);
        let mut idx = 0usize;
        let mut clut = 0u32;
        let mut tpage = 0u32;
        let first_color = self.fifo[idx] & 0xff_ffff;
        for vi in 0..verts {
            let mut color = first_color;
            if gou {
                color = self.fifo[idx] & 0xff_ffff;
                idx += 1;
            } else if vi == 0 {
                idx += 1; // flat: color word consumed once
            }
            let xy = self.fifo[idx];
            idx += 1;
            let (mut u, mut w) = (0u32, 0u32);
            if tex {
                let t = self.fifo[idx];
                idx += 1;
                u = t & 0xff;
                w = (t >> 8) & 0xff;
                if vi == 0 {
                    clut = (t >> 16) & 0xffff;
                }
                if vi == 1 {
                    tpage = (t >> 16) & 0xffff;
                }
            }
            vlist.push(Vertex {
                x: s11(xy & 0xffff) + self.off_x,
                y: s11((xy >> 16) & 0xffff) + self.off_y,
                r: (color & 0xff) as i32,
                g: ((color >> 8) & 0xff) as i32,
                b: ((color >> 16) & 0xff) as i32,
                u: u as i32,
                v: w as i32,
            });
        }
        if tex {
            self.apply_texpage(tpage);
        }

        let opts = PolyOpts { tex, gou, semi, raw, clut };
        if self.capture {
            let clip = [self.draw_x0, self.draw_y0, self.draw_x1, self.draw_y1];
            let hv = |v: &Vertex| HwVert {
                x: v.x,
                y: v.y,
                r: v.r as u8,
                g: v.g as u8,
                b: v.b as u8,
                u: v.u,
                v: v.v,
            };
            let texp = if tex {
                Some(TexParams {
                    texpage: [self.tex_page_x, self.tex_page_y],
                    clut: [((clut & 0x3f) * 16) as i32, ((clut >> 6) & 0x1ff) as i32],
                    win_mask: [self.tex_win_mask_x, self.tex_win_mask_y],
                    win_off: [self.tex_win_off_x, self.tex_win_off_y],
                    depth: self.tex_depth,
                    raw,
                })
            } else {
                None
            };
            let sm = self.semi_mode;
            self.prims.push(HwPrim::Tri { v: [hv(&vlist[0]), hv(&vlist[1]), hv(&vlist[2])], clip, tex: texp, semi, semi_mode: sm });
            if verts == 4 {
                self.prims.push(HwPrim::Tri { v: [hv(&vlist[1]), hv(&vlist[2]), hv(&vlist[3])], clip, tex: texp, semi, semi_mode: sm });
            }
        }
        self.fill_triangle(vlist[0], vlist[1], vlist[2], opts);
        if verts == 4 {
            self.fill_triangle(vlist[1], vlist[2], vlist[3], opts);
        }
    }

    fn apply_texpage(&mut self, tpage: u32) {
        self.tex_page_x = ((tpage & 0xf) * 64) as i32;
        self.tex_page_y = (((tpage >> 4) & 1) * 256) as i32;
        self.semi_mode = (tpage >> 5) & 3;
        self.tex_depth = (tpage >> 7) & 3;
    }

    fn fill_triangle(&mut self, a: Vertex, mut b: Vertex, mut c: Vertex, o: PolyOpts) {
        // Hardware size rejection: polygons spanning >1023 horizontally or >511
        // vertically are NOT drawn.
        if a.x.max(b.x).max(c.x) - a.x.min(b.x).min(c.x) >= 1024 {
            return;
        }
        if a.y.max(b.y).max(c.y) - a.y.min(b.y).min(c.y) >= 512 {
            return;
        }

        // signed area * 2; skip degenerate. Negative area => clockwise winding.
        let mut area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
        if area == 0 {
            return;
        }
        if area < 0 {
            std::mem::swap(&mut b, &mut c);
            area = -area;
        }

        let min_x = self.draw_x0.max(a.x.min(b.x).min(c.x));
        let max_x = self.draw_x1.min(a.x.max(b.x).max(c.x));
        let min_y = self.draw_y0.max(a.y.min(b.y).min(c.y));
        let max_y = self.draw_y1.min(a.y.max(b.y).max(c.y));
        if min_x > max_x || min_y > max_y {
            return;
        }

        let dw0dx = b.y - c.y;
        let dw0dy = c.x - b.x;
        let dw1dx = c.y - a.y;
        let dw1dy = a.x - c.x;
        let dw2dx = a.y - b.y;
        let dw2dy = b.x - a.x;
        let mut w0row = (b.x - min_x) * (c.y - min_y) - (c.x - min_x) * (b.y - min_y);
        let mut w1row = (c.x - min_x) * (a.y - min_y) - (a.x - min_x) * (c.y - min_y);
        let mut w2row = (a.x - min_x) * (b.y - min_y) - (b.x - min_x) * (a.y - min_y);

        let inv = 1.0f64 / area as f64;
        let clut_x = ((o.clut & 0x3f) * 16) as i32;
        let clut_y = ((o.clut >> 6) & 0x1ff) as i32;
        let (gou, tex, semi, raw) = (o.gou, o.tex, o.semi, o.raw);
        let mask_or: u16 = if self.force_mask { 0x8000 } else { 0 };
        let check_mask = self.check_mask;
        let dither = self.dither;

        for y in min_y..=max_y {
            let mut w0 = w0row;
            let mut w1 = w1row;
            let mut w2 = w2row;
            for x in min_x..=max_x {
                if (w0 | w1 | w2) >= 0 {
                    let (mut r, mut g, mut bl) = if gou {
                        (
                            (w0 as f64 * a.r as f64 + w1 as f64 * b.r as f64 + w2 as f64 * c.r as f64) * inv,
                            (w0 as f64 * a.g as f64 + w1 as f64 * b.g as f64 + w2 as f64 * c.g as f64) * inv,
                            (w0 as f64 * a.b as f64 + w1 as f64 * b.b as f64 + w2 as f64 * c.b as f64) * inv,
                        )
                    } else {
                        (a.r as f64, a.g as f64, a.b as f64)
                    };

                    let idx = ((y & 511) as usize) * 1024 + (x & 1023) as usize;
                    if tex {
                        let tu = (((w0 as f64 * a.u as f64 + w1 as f64 * b.u as f64 + w2 as f64 * c.u as f64) * inv) as i32) & 0xff;
                        let tv = (((w0 as f64 * a.v as f64 + w1 as f64 * b.v as f64 + w2 as f64 * c.v as f64) * inv) as i32) & 0xff;
                        let texel = self.sample_texture(tu, tv, clut_x, clut_y);
                        if texel == 0 {
                            w0 += dw0dx;
                            w1 += dw1dx;
                            w2 += dw2dx;
                            continue;
                        }
                        let mut color = if raw {
                            texel
                        } else {
                            let tr = ((texel & 0x1f) << 3) as f64;
                            let tg = (((texel >> 5) & 0x1f) << 3) as f64;
                            let tb = (((texel >> 10) & 0x1f) << 3) as f64;
                            to555((tr * r / 128.0).min(255.0), (tg * g / 128.0).min(255.0), (tb * bl / 128.0).min(255.0))
                        };
                        if semi && (texel & 0x8000) != 0 {
                            color = self.blend(self.vget(x, y), color);
                        }
                        if !check_mask || (self.vram[idx] & 0x8000) == 0 {
                            self.vram[idx] = color | mask_or;
                        }
                    } else {
                        if dither {
                            let d = DITHER[((y & 3) * 4 + (x & 3)) as usize] as f64;
                            r = clampf(r + d);
                            g = clampf(g + d);
                            bl = clampf(bl + d);
                        }
                        let mut color = to555(r, g, bl);
                        if semi {
                            color = self.blend(self.vget(x, y), color);
                        }
                        if !check_mask || (self.vram[idx] & 0x8000) == 0 {
                            self.vram[idx] = color | mask_or;
                        }
                    }
                }
                w0 += dw0dx;
                w1 += dw1dx;
                w2 += dw2dx;
            }
            w0row += dw0dy;
            w1row += dw1dy;
            w2row += dw2dy;
        }
    }

    fn sample_texture(&self, u: i32, v: i32, clut_x: i32, clut_y: i32) -> u16 {
        let u = (u & !self.tex_win_mask_x) | (self.tex_win_off_x & self.tex_win_mask_x);
        let v = (v & !self.tex_win_mask_y) | (self.tex_win_off_y & self.tex_win_mask_y);
        match self.tex_depth {
            0 => {
                // 4-bit CLUT
                let word = self.vget(self.tex_page_x + (u >> 2), self.tex_page_y + v);
                let idx = (word >> ((u & 3) * 4)) & 0xf;
                self.vget(clut_x + idx as i32, clut_y)
            }
            1 => {
                // 8-bit CLUT
                let word = self.vget(self.tex_page_x + (u >> 1), self.tex_page_y + v);
                let idx = (word >> ((u & 1) * 8)) & 0xff;
                self.vget(clut_x + idx as i32, clut_y)
            }
            _ => self.vget(self.tex_page_x + u, self.tex_page_y + v), // 15-bit direct
        }
    }

    // 4 semi-transparency modes: B+F/2, B+F, B-F, B+F/4
    fn blend(&self, back: u16, front: u16) -> u16 {
        let br = (back & 0x1f) as i32;
        let bg = ((back >> 5) & 0x1f) as i32;
        let bb = ((back >> 10) & 0x1f) as i32;
        let fr = (front & 0x1f) as i32;
        let fg = ((front >> 5) & 0x1f) as i32;
        let fb = ((front >> 10) & 0x1f) as i32;
        let (mut r, mut g, mut b);
        match self.semi_mode {
            0 => {
                r = (br + fr) >> 1;
                g = (bg + fg) >> 1;
                b = (bb + fb) >> 1;
            }
            1 => {
                r = br + fr;
                g = bg + fg;
                b = bb + fb;
            }
            2 => {
                r = br - fr;
                g = bg - fg;
                b = bb - fb;
            }
            _ => {
                r = br + (fr >> 2);
                g = bg + (fg >> 2);
                b = bb + (fb >> 2);
            }
        }
        r = r.clamp(0, 31);
        g = g.clamp(0, 31);
        b = b.clamp(0, 31);
        ((b << 10) | (g << 5) | r) as u16
    }

    // ---- rectangles / sprites ----------------------------------------------
    fn draw_rect(&mut self) {
        let cmd = self.cmd;
        let tex = cmd & 0x04 != 0;
        let semi = cmd & 0x02 != 0;
        let raw = cmd & 0x01 != 0;
        let size = (cmd >> 27) & 3;
        let mut i = 0usize;
        let color = self.fifo[i] & 0xff_ffff;
        i += 1;
        let xy = self.fifo[i];
        i += 1;
        let x = s11(xy & 0xffff) + self.off_x;
        let y = s11((xy >> 16) & 0xffff) + self.off_y;
        let (mut u0, mut v0, mut clut) = (0i32, 0i32, 0u32);
        if tex {
            let t = self.fifo[i];
            i += 1;
            u0 = (t & 0xff) as i32;
            v0 = ((t >> 8) & 0xff) as i32;
            clut = (t >> 16) & 0xffff;
        }
        let (w, h) = if size == 0 {
            let wh = self.fifo[i];
            ((wh & 0xffff) as i32, ((wh >> 16) & 0xffff) as i32)
        } else {
            let s = [0, 1, 8, 16][size as usize];
            (s, s)
        };

        let r = (color & 0xff) as f64;
        let g = ((color >> 8) & 0xff) as f64;
        let b = ((color >> 16) & 0xff) as f64;
        let clut_x = ((clut & 0x3f) * 16) as i32;
        let clut_y = ((clut >> 6) & 0x1ff) as i32;
        if self.capture {
            let clip = [self.draw_x0, self.draw_y0, self.draw_x1, self.draw_y1];
            let (cr, cg, cb) = ((color & 0xff) as u8, ((color >> 8) & 0xff) as u8, ((color >> 16) & 0xff) as u8);
            let mk = |px: i32, py: i32, pu: i32, pv: i32| HwVert { x: px, y: py, r: cr, g: cg, b: cb, u: pu, v: pv };
            let (tl, tr2, bl, br) =
                (mk(x, y, u0, v0), mk(x + w, y, u0 + w, v0), mk(x, y + h, u0, v0 + h), mk(x + w, y + h, u0 + w, v0 + h));
            let texp = if tex {
                Some(TexParams {
                    texpage: [self.tex_page_x, self.tex_page_y],
                    clut: [clut_x, clut_y],
                    win_mask: [self.tex_win_mask_x, self.tex_win_mask_y],
                    win_off: [self.tex_win_off_x, self.tex_win_off_y],
                    depth: self.tex_depth,
                    raw,
                })
            } else {
                None
            };
            let sm = self.semi_mode;
            self.prims.push(HwPrim::Tri { v: [tl, tr2, bl], clip, tex: texp, semi, semi_mode: sm });
            self.prims.push(HwPrim::Tri { v: [tr2, br, bl], clip, tex: texp, semi, semi_mode: sm });
        }
        for dy in 0..h {
            for dx in 0..w {
                let out;
                if tex {
                    let texel = self.sample_texture((u0 + dx) & 0xff, (v0 + dy) & 0xff, clut_x, clut_y);
                    if texel == 0 {
                        continue;
                    }
                    let mut o2 = if raw {
                        texel
                    } else {
                        let tr = ((texel & 0x1f) << 3) as f64;
                        let tg = (((texel >> 5) & 0x1f) << 3) as f64;
                        let tb = (((texel >> 10) & 0x1f) << 3) as f64;
                        to555((tr * r / 128.0).min(255.0), (tg * g / 128.0).min(255.0), (tb * b / 128.0).min(255.0))
                    };
                    if semi && (texel & 0x8000) != 0 {
                        o2 = self.blend(self.vget(x + dx, y + dy), o2);
                    }
                    out = o2;
                } else {
                    let mut o2 = to555(r, g, b);
                    if semi {
                        o2 = self.blend(self.vget(x + dx, y + dy), o2);
                    }
                    out = o2;
                }
                self.vput(x + dx, y + dy, out);
            }
        }
    }

    // ---- lines -------------------------------------------------------------
    fn draw_line(&mut self) {
        let gou = self.cmd & 0x10 != 0;
        let c0 = self.fifo[0] & 0xff_ffff;
        let p0 = self.fifo[1];
        let c1 = if gou { self.fifo[2] & 0xff_ffff } else { c0 };
        let p1 = if gou { self.fifo[3] } else { self.fifo[2] };
        self.line(p0, p1, c0, c1);
    }
    fn exec_polyline(&mut self) {
        let gou = self.cmd & 0x10 != 0;
        let mut i = 0usize;
        let color = self.fifo[i] & 0xff_ffff;
        i += 1;
        let mut prev_xy = self.fifo[i];
        i += 1;
        let mut prev_c = color;
        while i < self.fifo.len() {
            let mut c = prev_c;
            if gou {
                c = self.fifo[i] & 0xff_ffff;
                i += 1;
            }
            if i >= self.fifo.len() {
                break;
            }
            let xy = self.fifo[i];
            i += 1;
            self.line(prev_xy, xy, prev_c, c);
            prev_xy = xy;
            prev_c = c;
        }
    }
    fn line(&mut self, p0: u32, p1: u32, c0: u32, c1: u32) {
        let mut x0 = s11(p0 & 0xffff) + self.off_x;
        let mut y0 = s11((p0 >> 16) & 0xffff) + self.off_y;
        let x1 = s11(p1 & 0xffff) + self.off_x;
        let y1 = s11((p1 >> 16) & 0xffff) + self.off_y;
        if (x1 - x0).abs() >= 1024 || (y1 - y0).abs() >= 512 {
            return; // hw size rejection
        }
        let dx = (x1 - x0).abs();
        let dy = (y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx - dy;
        let steps = dx.max(dy).max(1);
        let mut n = 0i32;
        loop {
            let t = n as f64 / steps as f64;
            let c0r = (c0 & 0xff) as f64;
            let c1r = (c1 & 0xff) as f64;
            let r = c0r + (c1r - c0r) * t;
            let c0g = ((c0 >> 8) & 0xff) as f64;
            let c1g = ((c1 >> 8) & 0xff) as f64;
            let g = c0g + (c1g - c0g) * t;
            let c0b = ((c0 >> 16) & 0xff) as f64;
            let c1b = ((c1 >> 16) & 0xff) as f64;
            let b = c0b + (c1b - c0b) * t;
            self.vput(x0, y0, to555(r, g, b));
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 > -dy {
                err -= dy;
                x0 += sx;
            }
            if e2 < dx {
                err += dx;
                y0 += sy;
            }
            n += 1;
        }
    }

    // ---- VRAM transfers ----------------------------------------------------
    fn copy_vram_to_vram(&mut self) {
        let src = self.fifo[1];
        let dst = self.fifo[2];
        let wh = self.fifo[3];
        let sx = (src & 0x3ff) as i32;
        let sy = ((src >> 16) & 0x1ff) as i32;
        let dx = (dst & 0x3ff) as i32;
        let dy = ((dst >> 16) & 0x1ff) as i32;
        let mut w = (wh & 0xffff) as i32;
        let mut h = ((wh >> 16) & 0xffff) as i32;
        if w == 0 {
            w = 1024;
        }
        if h == 0 {
            h = 512;
        }
        if self.capture {
            self.prims.push(HwPrim::Copy { sx, sy, dx, dy, w, h });
        }
        let mut tmp = vec![0u16; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                tmp[(y * w + x) as usize] = self.vget(sx + x, sy + y);
            }
        }
        for y in 0..h {
            for x in 0..w {
                let idx = (((dy + y) & 511) as usize) * VRAM_W + (((dx + x) & 1023) as usize);
                self.vram[idx] = tmp[(y * w + x) as usize];
            }
        }
    }

    fn start_copy_in(&mut self) {
        let dst = self.fifo[1];
        let wh = self.fifo[2];
        let mut w = (wh & 0xffff) as i32;
        let mut h = ((wh >> 16) & 0xffff) as i32;
        if w == 0 {
            w = 1024;
        }
        if h == 0 {
            h = 512;
        }
        self.copy = Some(CopyState { x: (dst & 0x3ff) as i32, y: ((dst >> 16) & 0x1ff) as i32, w, h, px: 0, py: 0 });
        self.mode = Mode::CopyIn;
        if self.capture {
            self.cap_upload.clear();
        }
    }
    fn copy_in_word(&mut self, word: u32) {
        self.put_copy_pixel((word & 0xffff) as u16);
        self.put_copy_pixel(((word >> 16) & 0xffff) as u16);
        let done = matches!(&self.copy, Some(c) if c.py >= c.h);
        if done {
            if self.capture {
                if let Some(c) = self.copy {
                    let data = std::mem::take(&mut self.cap_upload);
                    self.prims.push(HwPrim::Upload { x: c.x, y: c.y, w: c.w, h: c.h, data });
                }
            }
            self.mode = Mode::Command;
            self.copy = None;
        }
    }
    fn put_copy_pixel(&mut self, px: u16) {
        let (cx, cy, cpx, cpy) = match &self.copy {
            Some(c) if c.py < c.h => (c.x, c.y, c.px, c.py),
            _ => return,
        };
        let idx = (((cy + cpy) & 511) as usize) * VRAM_W + (((cx + cpx) & 1023) as usize);
        self.vram[idx] = px;
        if self.capture {
            self.cap_upload.push(px);
        }
        if let Some(c) = &mut self.copy {
            c.px += 1;
            if c.px >= c.w {
                c.px = 0;
                c.py += 1;
            }
        }
    }

    fn start_copy_out(&mut self) {
        let src = self.fifo[1];
        let wh = self.fifo[2];
        let mut w = (wh & 0xffff) as i32;
        let mut h = ((wh >> 16) & 0xffff) as i32;
        if w == 0 {
            w = 1024;
        }
        if h == 0 {
            h = 512;
        }
        self.copy = Some(CopyState { x: (src & 0x3ff) as i32, y: ((src >> 16) & 0x1ff) as i32, w, h, px: 0, py: 0 });
        self.mode = Mode::CopyOut;
    }
    fn copy_out_word(&mut self) -> u32 {
        let (lx, ly) = match &self.copy {
            Some(c) => (c.x + c.px, c.y + c.py),
            None => return 0,
        };
        let lo = self.vget(lx, ly);
        self.copy_advance();
        let (hx, hy) = match &self.copy {
            Some(c) => (c.x + c.px, c.y + c.py),
            None => return lo as u32,
        };
        let hi = self.vget(hx, hy);
        self.copy_advance();
        if let Some(c) = &self.copy {
            if c.py >= c.h {
                self.mode = Mode::Command;
            }
        }
        ((hi as u32) << 16) | (lo as u32)
    }
    fn copy_advance(&mut self) {
        if let Some(c) = &mut self.copy {
            c.px = (c.px + 1) % c.w;
            if c.px == 0 {
                c.py += 1;
            }
        }
    }

    fn reset(&mut self) {
        self.fifo.clear();
        self.need = 0;
        self.mode = Mode::Command;
        self.copy = None;
    }

    // ---- present: convert the displayed VRAM window to RGBA -----------------
    pub fn get_rgba(&mut self) -> Frame {
        let w = self.disp_w;
        let h = self.disp_h;
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let px = self.vget(self.disp_x + x as i32, self.disp_y + y as i32);
                let i = (y * w + x) * 4;
                out[i] = ((px & 0x1f) << 3) as u8;
                out[i + 1] = (((px >> 5) & 0x1f) << 3) as u8;
                out[i + 2] = (((px >> 10) & 0x1f) << 3) as u8;
                out[i + 3] = 255;
            }
        }
        Frame { data: out, width: w, height: h }
    }

    /// Read-only view of VRAM (for the hardware renderer / debug tooling).
    pub fn vram(&self) -> &[u16] {
        &self.vram
    }
}
