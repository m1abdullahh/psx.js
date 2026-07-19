//! A rotating 3D cube driven through the real GTE and GPU — the Rust twin of
//! `tools/demo3d.js`. Used by the screenshot mode, the example, and the native
//! shell's `--cube` demo. Exercises the full geometry pipeline: build a rotation
//! matrix, project each face's vertices with the GTE (RTPT), feed the projected
//! gouraud triangles to the GPU.

use crate::psx::Psx;

fn fix(x: f64) -> u32 {
    // JS FIX(x) = Math.round(x*4096) & 0xffff (round-half-up)
    (((x * 4096.0 + 0.5).floor()) as i64 as u32) & 0xffff
}
fn pack16(lo: u32, hi: u32) -> u32 {
    (lo & 0xffff) | ((hi & 0xffff) << 16)
}

fn set_rotation(psx: &mut Psx, ax: f64, ay: f64) {
    let (cx, sx, cy, sy) = (ax.cos(), ax.sin(), ay.cos(), ay.sin());
    let m = [cy, sy * sx, sy * cx, 0.0, cx, -sx, -sy, cy * sx, cy * cx].map(fix);
    let g = &mut psx.cpu.gte;
    g.write_control(0, pack16(m[0], m[1]));
    g.write_control(1, pack16(m[2], m[3]));
    g.write_control(2, pack16(m[4], m[5]));
    g.write_control(3, pack16(m[6], m[7]));
    g.write_control(4, m[8]);
}

fn project(psx: &mut Psx, v: &[[i32; 3]; 3]) -> [[i32; 2]; 3] {
    let g = &mut psx.cpu.gte;
    g.write_data(0, pack16(v[0][0] as u32, v[0][1] as u32));
    g.write_data(1, v[0][2] as u32 & 0xffff);
    g.write_data(2, pack16(v[1][0] as u32, v[1][1] as u32));
    g.write_data(3, v[1][2] as u32 & 0xffff);
    g.write_data(4, pack16(v[2][0] as u32, v[2][1] as u32));
    g.write_data(5, v[2][2] as u32 & 0xffff);
    g.execute((0x12 << 26) | (1 << 25) | (1 << 19) | 0x30); // RTPT, sf=1
    let unpack = |w: u32| {
        let wi = w as i32;
        [(wi << 16) >> 16, wi >> 16]
    };
    [
        unpack(g.read_data(12)),
        unpack(g.read_data(13)),
        unpack(g.read_data(14)),
    ]
}

fn gp0_tri(psx: &mut Psx, p: &[[i32; 2]; 3], color: u32) {
    let xy = |q: &[i32; 2]| pack16(q[0] as u32, q[1] as u32);
    let g = &mut psx.bus.gpu;
    g.write_gp0((0x30 << 24) | color);
    g.write_gp0(xy(&p[0]));
    g.write_gp0(color);
    g.write_gp0(xy(&p[1]));
    g.write_gp0(color);
    g.write_gp0(xy(&p[2]));
}

/// Render one frame of the cube at `angle` into the GPU's VRAM.
pub fn render_cube(psx: &mut Psx, angle: f64) {
    // GPU setup: draw area = whole 320x240 display, offset 0, clear to navy
    {
        let g = &mut psx.bus.gpu;
        g.write_gp0((0xe3 << 24) | 0);
        g.write_gp0((0xe4 << 24) | (319 | (239 << 10)));
        g.write_gp0((0xe5 << 24) | 0);
        g.write_gp0(0x0200_0010); // fill: dark blue
        g.write_gp0(pack16(0, 0));
        g.write_gp0(pack16(320, 240));
    }

    // GTE setup: rotation, screen-center offsets, projection distance, translation
    set_rotation(psx, angle * 0.7, angle);
    {
        let g = &mut psx.cpu.gte;
        g.write_control(24, 160 << 16); // OFX
        g.write_control(25, 120 << 16); // OFY
        g.write_control(26, 300); // H
        g.write_control(5, 0);
        g.write_control(6, 0);
        g.write_control(7, 400); // TR: push +Z
    }

    let s = 90;
    let vtx = [
        [-s, -s, -s], [s, -s, -s], [s, s, -s], [-s, s, -s],
        [-s, -s, s], [s, -s, s], [s, s, s], [-s, s, s],
    ];
    let faces: [([usize; 4], u32); 6] = [
        ([0, 1, 2, 3], 0x0000ff), ([5, 4, 7, 6], 0x00ff00),
        ([4, 0, 3, 7], 0xff0000), ([1, 5, 6, 2], 0xffff00),
        ([4, 5, 1, 0], 0xff00ff), ([3, 2, 6, 7], 0x00ffff),
    ];
    for (idx, color) in faces {
        let p = project(psx, &[vtx[idx[0]], vtx[idx[1]], vtx[idx[2]]]);
        gp0_tri(psx, &p, color);
        let p = project(psx, &[vtx[idx[0]], vtx[idx[2]], vtx[idx[3]]]);
        gp0_tri(psx, &p, color);
    }
}

/// A self-contained texture-mapping demo: upload a 64x64 15-bit texture into
/// VRAM, then draw it on a quad. Exercises the CPU→VRAM transfer, texpage
/// selection, and textured rasterization — the path the hardware renderer's
/// CLUT/texture sampling is validated against.
pub fn render_textured_quad(psx: &mut Psx) {
    let g = &mut psx.bus.gpu;

    // draw area = whole display, offset 0, background fill (dark grey)
    g.write_gp0((0xe3 << 24) | 0);
    g.write_gp0((0xe4 << 24) | (319 | (239 << 10)));
    g.write_gp0((0xe5 << 24) | 0);
    g.write_gp0(0x0220_2020);
    g.write_gp0(pack16(0, 0));
    g.write_gp0(pack16(320, 240));

    // Build a 64x64 15-bit texture: a red/green gradient with a white 16px grid.
    let mut pixels = [0u16; 64 * 64];
    for ty in 0..64usize {
        for tx in 0..64usize {
            let c = if tx % 16 == 0 || ty % 16 == 0 {
                0x7fff // white grid line
            } else {
                let r5 = ((tx / 2) & 0x1f) as u16;
                let g5 = ((ty / 2) & 0x1f) as u16;
                let b5 = 8u16; // constant blue tint (keeps every texel non-zero)
                r5 | (g5 << 5) | (b5 << 10)
            };
            pixels[ty * 64 + tx] = c;
        }
    }
    // upload to VRAM at texture page (512, 0)
    g.write_gp0(0xa0 << 24);
    g.write_gp0(pack16(512, 0));
    g.write_gp0(pack16(64, 64));
    for i in 0..(64 * 64 / 2) {
        let lo = pixels[i * 2] as u32;
        let hi = pixels[i * 2 + 1] as u32;
        g.write_gp0(lo | (hi << 16));
    }

    // textured quad (raw, opaque): page x=512 -> bits 0..3 = 8, 15-bit depth = 2<<7
    let tpage = 8u32 | (2 << 7);
    g.write_gp0(0x2d00_0000); // raw textured quad; color word ignored
    g.write_gp0(pack16(80, 60));
    g.write_gp0(0); // uv0 = (0,0), clut = 0
    g.write_gp0(pack16(240, 60));
    g.write_gp0(63 | (tpage << 16)); // uv1 = (63,0), texpage
    g.write_gp0(pack16(80, 180));
    g.write_gp0(0 | (63 << 8)); // uv2 = (0,63)
    g.write_gp0(pack16(240, 180));
    g.write_gp0(63 | (63 << 8)); // uv3 = (63,63)
}

/// Semi-transparency + sprite demo: a gray background with an opaque white band
/// (drawn as a *sprite*), then four white semi-transparent quads — one per PSX
/// blend mode (B/2+F/2, B+F, B-F, B+F/4). Each mode blends white over the scene
/// differently: mid-gray, white, black, and a slight lift.
pub fn render_blend_demo(psx: &mut Psx) {
    let g = &mut psx.bus.gpu;

    g.write_gp0((0xe3 << 24) | 0);
    g.write_gp0((0xe4 << 24) | (319 | (239 << 10)));
    g.write_gp0((0xe5 << 24) | 0);

    // background fill (mid grey)
    g.write_gp0(0x0260_6060);
    g.write_gp0(pack16(0, 0));
    g.write_gp0(pack16(320, 240));

    // opaque white horizontal band, drawn as a flat sprite (0x60)
    g.write_gp0(0x60ff_ffff);
    g.write_gp0(pack16(0, 100));
    g.write_gp0(pack16(320, 40));

    // four white semi-transparent quads, one per blend mode
    for m in 0..4u32 {
        g.write_gp0((0xe1 << 24) | (m << 5)); // draw mode: semi-transparency mode = m
        let x0 = (20 + (m as i32) * 80) as u32;
        let x1 = x0 + 60;
        let (y0, y1) = (20u32, 220u32);
        g.write_gp0(0x2aff_ffff); // semi-transparent flat quad, white
        g.write_gp0(pack16(x0, y0));
        g.write_gp0(pack16(x1, y0));
        g.write_gp0(pack16(x0, y1));
        g.write_gp0(pack16(x1, y1));
    }
}

/// A 4-bit **palettized** (CLUT) texture demo — the format most PSX games use.
/// Uploads a 16-colour palette + a 4-bit indexed texture, then draws it. This is
/// the path that exercises the fragment shader's CLUT lookup.
pub fn render_clut_quad(psx: &mut Psx) {
    let g = &mut psx.bus.gpu;

    g.write_gp0((0xe3 << 24) | 0);
    g.write_gp0((0xe4 << 24) | (319 | (239 << 10)));
    g.write_gp0((0xe5 << 24) | 0);
    g.write_gp0(0x0220_2020);
    g.write_gp0(pack16(0, 0));
    g.write_gp0(pack16(320, 240));

    // 16-entry palette (15-bit BGR555), none zero (0 = transparent).
    let palette: [u16; 16] = [
        0x001f, 0x03e0, 0x7c00, 0x03ff, 0x7c1f, 0x7fe0, 0x7fff, 0x0210,
        0x0200, 0x4000, 0x021f, 0x421f, 0x43e0, 0x7c10, 0x1084, 0x2108,
    ];
    // upload palette to VRAM at (512, 256): 16 pixels wide, 1 tall -> 8 words
    g.write_gp0(0xa0 << 24);
    g.write_gp0(pack16(512, 256));
    g.write_gp0(pack16(16, 1));
    for i in 0..8 {
        let lo = palette[i * 2] as u32;
        let hi = palette[i * 2 + 1] as u32;
        g.write_gp0(lo | (hi << 16));
    }

    // 64x64 4-bit indexed texture: a 4x4 grid of the 16 palette colours.
    // Packed 4 texels per 16-bit VRAM word -> 16 words per row, 64 rows. Each
    // 32-bit CPU->VRAM transfer word carries two 16-bit VRAM words.
    let mut tex_words = [0u16; 16 * 64];
    for ty in 0..64usize {
        for wx in 0..16usize {
            let mut word = 0u16;
            for k in 0..4usize {
                let tx = wx * 4 + k;
                let idx = ((tx / 16) + (ty / 16) * 4) as u16 & 0xf;
                word |= idx << (k * 4);
            }
            tex_words[ty * 16 + wx] = word;
        }
    }
    g.write_gp0(0xa0 << 24);
    g.write_gp0(pack16(512, 0));
    g.write_gp0(pack16(16, 64));
    for i in 0..(16 * 64 / 2) {
        let lo = tex_words[i * 2] as u32;
        let hi = tex_words[i * 2 + 1] as u32;
        g.write_gp0(lo | (hi << 16));
    }

    // textured quad (raw, opaque): page x=512 -> 8, 4-bit depth = 0.
    let tpage = 8u32; // depth bits (7..6) = 0 -> 4-bit CLUT
    // CLUT at (512,256): clut_x=512 -> (clut&0x3f)=32; clut_y=256 -> (clut>>6)=256.
    let clut = 32u32 | (256 << 6);
    g.write_gp0(0x2d00_0000);
    g.write_gp0(pack16(80, 60));
    g.write_gp0(0 | (clut << 16)); // uv0 = (0,0), CLUT
    g.write_gp0(pack16(240, 60));
    g.write_gp0(63 | (tpage << 16)); // uv1 = (63,0), texpage
    g.write_gp0(pack16(80, 180));
    g.write_gp0(0 | (63 << 8)); // uv2 = (0,63)
    g.write_gp0(pack16(240, 180));
    g.write_gp0(63 | (63 << 8)); // uv3 = (63,63)
}
