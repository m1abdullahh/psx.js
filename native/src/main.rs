// Native PSX — headless EXE runner (mirrors tools/run-exe.js). Loads a PS-EXE,
// runs it, and streams its BIOS-TTY output. Stops when the program goes quiet
// (no new output) or spins printing the same line forever. The winit/wgpu
// window shell lands once the core is validated.

use psx::exe::DEFAULT_SP;
use psx::psx::Psx;
use std::fs;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: psx <file.exe>");
        std::process::exit(2);
    }
    let path = &args[1];
    let bytes = fs::read(path).unwrap_or_else(|e| {
        eprintln!("cannot read {path}: {e}");
        std::process::exit(2);
    });

    let mut psx = Psx::new();
    psx.bus.bios.echo = true;
    psx.load_exe(&bytes, DEFAULT_SP);

    let max_steps: u64 = 60_000_000;
    let idle_limit: u64 = 800_000;

    // Line-repeat hang detection (a program stuck printing "VSync: timeout").
    let mut cur_line: Vec<u8> = Vec::new();
    let mut last_line: Option<Vec<u8>> = None;
    let mut repeat = 0u32;
    let mut hang = false;

    let (mut processed, mut last_len, mut idle, mut steps) = (0usize, 0usize, 0u64, 0u64);
    while steps < max_steps {
        psx.step();
        steps += 1;

        // consume newly emitted TTY bytes through the line tracker
        let tty = &psx.bus.bios.tty;
        while processed < tty.len() {
            let b = tty[processed];
            processed += 1;
            if b == b'\n' {
                if last_line.as_deref() == Some(cur_line.as_slice()) {
                    repeat += 1;
                    if repeat > 40 {
                        hang = true;
                    }
                } else {
                    last_line = Some(cur_line.clone());
                    repeat = 0;
                }
                cur_line.clear();
            } else if cur_line.len() < 256 {
                cur_line.push(b);
            }
        }
        if hang {
            break;
        }
        let len = tty.len();
        if len != last_len {
            last_len = len;
            idle = 0;
        } else {
            idle += 1;
            if idle >= idle_limit {
                break;
            }
        }
    }
    eprintln!("\n--- {steps} steps{} ---", if hang { ", hang" } else { "" });
}
