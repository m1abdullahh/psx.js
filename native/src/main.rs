// Native PSX — command-line entry.
//
//   psx <file.exe>           run a PS-EXE in a native window (GUI)
//   psx --cube               run the rotating-cube demo in a native window
//   psx --tty <file.exe>     run headless, stream BIOS-TTY output (test harness)
//   psx --png <out> <target> [frames]
//                            headless screenshot; target = "cube" or a .exe path

use psx::demo::render_cube;
use psx::exe::DEFAULT_SP;
use psx::png::encode_png;
use psx::psx::Psx;
use std::fs;

mod shell;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("--tty") => run_tty(args.get(2).map(|s| s.as_str())),
        Some("--png") => screenshot(&args[2..]),
        Some("--cube") => shell::run(shell::Source::Cube).unwrap_or_else(fail),
        Some(path) if !path.starts_with("--") => {
            shell::run(shell::Source::Exe(path.to_string())).unwrap_or_else(fail)
        }
        _ => {
            eprintln!("usage: psx <file.exe> | --cube | --tty <file.exe> | --png <out> <cube|file.exe> [frames]");
            std::process::exit(2);
        }
    }
}

fn fail(e: Box<dyn std::error::Error>) {
    eprintln!("error: {e}");
    std::process::exit(1);
}

/// Headless PS-EXE runner: stream BIOS-TTY output, stop when quiet or hung.
fn run_tty(path: Option<&str>) {
    let path = path.unwrap_or_else(|| {
        eprintln!("usage: psx --tty <file.exe>");
        std::process::exit(2);
    });
    let bytes = fs::read(path).unwrap_or_else(|e| {
        eprintln!("cannot read {path}: {e}");
        std::process::exit(2);
    });

    let mut psx = Psx::new();
    psx.bus.bios.echo = true;
    psx.load_exe(&bytes, DEFAULT_SP);

    let max_steps: u64 = 60_000_000;
    let idle_limit: u64 = 800_000;
    let mut cur_line: Vec<u8> = Vec::new();
    let mut last_line: Option<Vec<u8>> = None;
    let mut repeat = 0u32;
    let mut hang = false;
    let (mut processed, mut last_len, mut idle, mut steps) = (0usize, 0usize, 0u64, 0u64);
    while steps < max_steps {
        psx.step();
        steps += 1;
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

/// Headless screenshot: render a target and write a PNG of the display window.
fn screenshot(args: &[String]) {
    if args.len() < 2 {
        eprintln!("usage: psx --png <out.png> <cube|file.exe> [frames]");
        std::process::exit(2);
    }
    let out = &args[0];
    let target = &args[1];
    let frames: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(180);

    let mut psx = Psx::new();
    if target == "cube" {
        render_cube(&mut psx, 0.6);
    } else {
        let bytes = fs::read(target).unwrap_or_else(|e| {
            eprintln!("cannot read {target}: {e}");
            std::process::exit(2);
        });
        psx.load_exe(&bytes, DEFAULT_SP);
        for _ in 0..frames {
            psx.run_frame();
        }
    }

    let frame = psx.bus.gpu.get_rgba();
    let png = encode_png(&frame.data, frame.width, frame.height);
    fs::write(out, &png).unwrap_or_else(|e| {
        eprintln!("cannot write {out}: {e}");
        std::process::exit(2);
    });
    eprintln!("wrote {out} ({}x{}, {} bytes)", frame.width, frame.height, png.len());
}
