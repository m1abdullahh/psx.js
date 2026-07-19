// Full-pipeline validation: the rotating cube from tools/demo3d.js, driven end
// to end through the *Rust* GTE (RTPT projection) and GPU (gouraud rasterizer).
// Dumps VRAM as little-endian u16 for byte comparison against the JS reference.
//
//   cargo run --example cube -- <out.bin> [angle]

use psx::psx::Psx;
use std::fs;
use std::io::Write;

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
        let t1 = [vtx[idx[0]], vtx[idx[1]], vtx[idx[2]]];
        let p = project(psx, &t1);
        gp0_tri(psx, &p, color);
        let t2 = [vtx[idx[0]], vtx[idx[2]], vtx[idx[3]]];
        let p = project(psx, &t2);
        gp0_tri(psx, &p, color);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = args.get(1).map(|s| s.as_str()).unwrap_or("/tmp/cube_rs_full.bin");
    let angle: f64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.6);

    let mut psx = Psx::new();
    render_cube(&mut psx, angle);

    let vram = psx.bus.gpu.vram();
    let mut bytes = Vec::with_capacity(vram.len() * 2);
    for &w in vram {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    fs::File::create(out).unwrap().write_all(&bytes).unwrap();
    eprintln!("wrote {out}");
}
