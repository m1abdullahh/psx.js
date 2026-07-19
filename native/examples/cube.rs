// Full-pipeline validation: render the cube through the Rust GTE+GPU and dump
// VRAM as little-endian u16 for byte comparison against the JS reference.
//
//   cargo run --example cube -- <out.bin> [angle]

use psx::demo::render_cube;
use psx::psx::Psx;
use std::fs;
use std::io::Write;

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
