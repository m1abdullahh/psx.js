// GPU validation helper: replay a captured GP0 command stream into a fresh GPU
// and dump the resulting VRAM as little-endian u16 bytes. Paired with a JS
// script that captures the same stream, this proves the Rust rasterizer matches
// the JS reference byte-for-byte.
//
//   cargo run --example gpu_replay -- <gp0-hex-file> <out.bin>

use psx::gpu::Gpu;
use std::fs;
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let input = &args[1];
    let output = &args[2];

    let text = fs::read_to_string(input).expect("read gp0 file");
    let mut gpu = Gpu::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let word = u32::from_str_radix(line.trim_start_matches("0x"), 16).expect("hex word");
        gpu.write_gp0(word);
    }

    let vram = gpu.vram();
    let mut bytes = Vec::with_capacity(vram.len() * 2);
    for &w in vram {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    let mut f = fs::File::create(output).expect("create out");
    f.write_all(&bytes).expect("write out");
    eprintln!("wrote {} ({} bytes)", output, bytes.len());
}
