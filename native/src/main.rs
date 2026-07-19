// Native PSX — command-line entry.
//
//   psx <file.exe>           run a PS-EXE in a native window (GUI)
//   psx --cube               run the rotating-cube demo in a native window
//   psx --tty <file.exe>     run headless, stream BIOS-TTY output (test harness)
//   psx --png <out> <target> [frames]
//                            headless screenshot; target = "cube" or a .exe path

use psx::demo::{render_blend_demo, render_clut_quad, render_cube, render_textured_quad};
use psx::disc::Disc;
use psx::exe::DEFAULT_SP;
use psx::png::encode_png;
use psx::psx::Psx;
use std::fs;

mod hw_renderer;
mod shell;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() <= 1 {
        // Launched with no arguments (e.g. double-clicked): show file pickers.
        launch_gui();
        return;
    }
    match args.get(1).map(|s| s.as_str()) {
        Some("--tty") => run_tty(args.get(2).map(|s| s.as_str())),
        Some("--png") => screenshot(&args[2..]),
        Some("--boot") => boot_window(&args[2..], 0, false),
        Some("--hw-boot") => boot_window(&args[2..], 3, false),
        Some("--pure-boot") => boot_window(&args[2..], 3, true),
        Some("--boot-png") => boot(&args[2..]),
        Some("--hw-boot-png") => hw_boot(&args[2..]),
        Some("--audio-check") => audio_check(&args[2..]),
        Some("--pure-png") => pure_png(&args[2..]),
        Some("--hw-png") => hw_screenshot(args.get(2).map(|s| s.as_str())),
        Some("--hw-upscale") => hw_upscale(&args[2..]),
        Some("--upscale-compare") => upscale_compare(args.get(2).map(|s| s.as_str()).unwrap_or("/tmp/upscale_compare.png")),
        Some("--hw-compare") => compare(args.get(2).map(|s| s.as_str()).unwrap_or("/tmp/cube_compare.png"), |p| render_cube(p, 0.6)),
        Some("--tex-compare") => compare(args.get(2).map(|s| s.as_str()).unwrap_or("/tmp/tex_compare.png"), render_textured_quad),
        Some("--clut-compare") => compare(args.get(2).map(|s| s.as_str()).unwrap_or("/tmp/clut_compare.png"), render_clut_quad),
        Some("--blend-compare") => compare(args.get(2).map(|s| s.as_str()).unwrap_or("/tmp/blend_compare.png"), render_blend_demo),
        Some("--cube") => shell::run(shell::Source::Cube, 0, false).unwrap_or_else(fail),
        Some("--hw-cube") => {
            let scale = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(4);
            shell::run(shell::Source::Cube, scale, false).unwrap_or_else(fail)
        }
        Some(path) if !path.starts_with("--") => {
            shell::run(shell::Source::Exe(path.to_string()), 0, false).unwrap_or_else(fail)
        }
        _ => {
            eprintln!(
                "usage:\n  \
                 psx <file.exe>                 run a PS-EXE in a window\n  \
                 psx --cube                     rotating-cube demo (window)\n  \
                 psx --boot <bios> [disc]       boot a BIOS/disc in a window\n  \
                 psx --tty <file.exe>           headless: stream BIOS-TTY output\n  \
                 psx --png <out> <cube|exe>     headless: software screenshot\n  \
                 psx --hw-png <out>             headless: hardware-rendered cube\n  \
                 psx --hw-compare <out>         headless: software | hardware\n  \
                 psx --boot-png <bios> [disc|-] [steps] [out]   headless boot screenshot"
            );
            std::process::exit(2);
        }
    }
}

fn fail(e: Box<dyn std::error::Error>) {
    eprintln!("error: {e}");
    std::process::exit(1);
}

/// Double-click / no-args launch: pick a BIOS and (optionally) a game with native
/// file dialogs, then run in the window. Renderer + scale are switchable in-app
/// (F1/F2/F3, number keys).
fn launch_gui() {
    let bios = match rfd::FileDialog::new()
        .set_title("Select a PlayStation BIOS ROM (e.g. SCPH1001.BIN)")
        .add_filter("BIOS ROM", &["bin", "BIN", "rom", "ROM"])
        .pick_file()
    {
        Some(p) => p,
        None => return, // cancelled
    };
    let disc = rfd::FileDialog::new()
        .set_title("Select a game disc image (.bin) — or Cancel to boot the BIOS only")
        .add_filter("Disc image", &["bin", "BIN", "img", "IMG", "iso", "ISO"])
        .pick_file();

    let source = shell::Source::Boot {
        bios: bios.to_string_lossy().into_owned(),
        disc: disc.map(|d| d.to_string_lossy().into_owned()),
    };
    // Default to the hybrid hardware renderer at 3x; switch live with F1/F2/F3.
    if let Err(e) = shell::run(source, 3, false) {
        rfd::MessageDialog::new()
            .set_title("PSX — error")
            .set_description(e.to_string())
            .show();
    }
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

/// Boot a real BIOS (optionally with a disc) live in the native window.
///   psx --boot <bios.bin> [disc.bin]
fn boot_window(args: &[String], hw_scale: u32, pure: bool) {
    if args.is_empty() {
        eprintln!("usage: psx --boot <bios.bin> [disc.bin]");
        std::process::exit(2);
    }
    let bios = args[0].clone();
    let disc = args.get(1).filter(|s| s.as_str() != "-").cloned();
    shell::run(shell::Source::Boot { bios, disc }, hw_scale, pure).unwrap_or_else(fail);
}

/// Boot a real BIOS (optionally with a disc) for N steps, then screenshot the
/// display and report how far the boot got — headless. Mirrors tools/boot-cd.js.
///   psx --boot-png <bios.bin> [disc.bin|-] [steps] [out.png]
fn boot(args: &[String]) {
    if args.is_empty() {
        eprintln!("usage: psx --boot <bios.bin> [disc.bin|-] [steps] [out.png]");
        std::process::exit(2);
    }
    let bios = fs::read(&args[0]).unwrap_or_else(|e| {
        eprintln!("cannot read {}: {e}", args[0]);
        std::process::exit(2);
    });
    let disc_arg = args.get(1).map(|s| s.as_str()).unwrap_or("-");
    let steps: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(60_000_000);
    let out = args.get(3).map(|s| s.as_str()).unwrap_or("/tmp/boot.png");

    let mut psx = Psx::new();
    psx.load_bios(&bios);
    if disc_arg != "-" {
        let bytes = fs::read(disc_arg).unwrap_or_else(|e| {
            eprintln!("cannot read {disc_arg}: {e}");
            std::process::exit(2);
        });
        eprintln!("disc: {} sectors", bytes.len() / 2352);
        psx.load_disc(Disc::new(bytes));
    }

    for _ in 0..steps {
        psx.step();
    }

    let nonblank = psx.bus.gpu.vram().iter().filter(|&&p| p != 0).count();
    eprintln!("final PC = 0x{:08x}", psx.cpu.pc);
    eprintln!("VRAM non-blank pixels = {nonblank}");

    // raw VRAM dump (little-endian u16) for byte comparison against the JS reference
    let mut vbytes = Vec::with_capacity(psx.bus.gpu.vram().len() * 2);
    for &w in psx.bus.gpu.vram() {
        vbytes.extend_from_slice(&w.to_le_bytes());
    }
    let _ = fs::write(format!("{out}.vram.bin"), &vbytes);

    let frame = psx.bus.gpu.get_rgba();
    let png = encode_png(&frame.data, frame.width, frame.height);
    let _ = fs::write(out, &png);
    eprintln!("wrote {out} ({}x{})", frame.width, frame.height);
}

/// Boot a BIOS (optionally a disc) headless, then render one more frame through
/// the *hardware* renderer at an internal-resolution multiplier — used to view a
/// booted game upscaled, and to verify VRAM persistence.
///   psx --hw-boot-png <bios.bin> [disc|-] [steps] [scale] [out.png]
fn hw_boot(args: &[String]) {
    let bios = fs::read(&args[0]).unwrap_or_else(|e| {
        eprintln!("cannot read {}: {e}", args[0]);
        std::process::exit(2);
    });
    let disc_arg = args.get(1).map(|s| s.as_str()).unwrap_or("-");
    let steps: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(60_000_000);
    let scale: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1);
    let out = args.get(4).map(|s| s.as_str()).unwrap_or("/tmp/hw_boot.png");

    let mut psx = Psx::new();
    psx.load_bios(&bios);
    if disc_arg != "-" {
        let bytes = fs::read(disc_arg).unwrap_or_else(|e| {
            eprintln!("cannot read {disc_arg}: {e}");
            std::process::exit(2);
        });
        eprintln!("disc: {} sectors", bytes.len() / 2352);
        psx.load_disc(Disc::new(bytes));
    }
    for _ in 0..steps {
        psx.step();
    }
    // Advance frames until we catch one where the game is actively drawing a 3D
    // scene (some frames — pauses, "game over" — redraw nothing and rely on the
    // persistent framebuffer, which would give us nothing to upscale).
    psx.bus.gpu.capture = true;
    for _ in 0..600 {
        psx.bus.gpu.prims.clear();
        psx.run_frame();
        if psx.bus.gpu.prims.len() > 300 {
            break;
        }
    }
    let disp = psx.bus.gpu.display_rect();
    eprintln!("final PC = 0x{:08x}, captured {} primitives", psx.cpu.pc, psx.bus.gpu.prims.len());
    let (rgba, w, h) = hw_renderer::render_once(&psx.bus.gpu.prims, disp, psx.bus.gpu.vram(), scale);
    fs::write(out, encode_png(&rgba, w, h)).unwrap();
    eprintln!("wrote {out} ({w}x{h}, {scale}x)");
}

/// Boot a game headless and report whether the SPU is synthesizing audio — a
/// way to validate the audio pipeline without an output device.
///   psx --audio-check <bios> [disc|-] [steps]
fn audio_check(args: &[String]) {
    let bios = fs::read(&args[0]).unwrap_or_else(|e| {
        eprintln!("cannot read {}: {e}", args[0]);
        std::process::exit(2);
    });
    let disc_arg = args.get(1).map(|s| s.as_str()).unwrap_or("-");
    let steps: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(900_000_000);

    let mut psx = Psx::new();
    psx.load_bios(&bios);
    if disc_arg != "-" {
        let bytes = fs::read(disc_arg).unwrap();
        psx.load_disc(Disc::new(bytes));
    }
    for _ in 0..steps {
        psx.step();
    }
    let (mut peak, mut nonzero, mut total) = (0f32, 0usize, 0usize);
    for _ in 0..180 {
        psx.run_frame();
        let mut l = [0f32; 735];
        let mut r = [0f32; 735];
        psx.bus.spu.mix(&mut l, &mut r);
        for i in 0..735 {
            peak = peak.max(l[i].abs()).max(r[i].abs());
            if l[i] != 0.0 || r[i] != 0.0 {
                nonzero += 1;
            }
            total += 1;
        }
    }
    eprintln!(
        "active_voices={}, peak_amplitude={peak:.4}, non-silent={nonzero}/{total} samples",
        psx.bus.spu.active_voices()
    );
}

/// Boot a game and render it through the *pure* GPU-resident-VRAM path — VRAM is
/// maintained entirely on the GPU from captured operations (uploads/fills/copies),
/// with no per-frame reseed from the software rasterizer — then screenshot.
///   psx --pure-png <bios> [disc|-] [frames] [scale] [out.png]
fn pure_png(args: &[String]) {
    let bios = fs::read(&args[0]).unwrap_or_else(|e| {
        eprintln!("cannot read {}: {e}", args[0]);
        std::process::exit(2);
    });
    let disc_arg = args.get(1).map(|s| s.as_str()).unwrap_or("-");
    let frames: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(2200);
    let scale: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(4);
    let out = args.get(4).map(|s| s.as_str()).unwrap_or("/tmp/pure.png");

    let mut psx = Psx::new();
    psx.load_bios(&bios);
    if disc_arg != "-" {
        let bytes = fs::read(disc_arg).unwrap();
        psx.load_disc(Disc::new(bytes));
    }

    let mut hw = hw_renderer::HwRenderer::new(scale);
    psx.bus.gpu.capture = true;

    // Drive the pure path exactly as the live window does — accumulate every
    // frame into the persistent display target (drawn content stays), pressing
    // Start partway through to reach a mostly-static screen (character select).
    let total = frames + 900;
    for f in 0..total {
        if f == frames + 40 {
            psx.set_button(psx::sio::pad::START, true);
        }
        if f == frames + 44 {
            psx.set_button(psx::sio::pad::START, false);
        }
        psx.bus.gpu.prims.clear();
        psx.run_frame();
        hw.accumulate(&psx.bus.gpu.prims);
    }
    let (rgba, w, h) = hw.read_display(psx.bus.gpu.display_rect());
    fs::write(out, encode_png(&rgba, w, h)).unwrap();
    eprintln!("wrote {out} ({w}x{h}, pure GPU-resident VRAM, {scale}x)");
}

/// Render the cube through the hardware renderer at an internal-resolution
/// multiplier and write a PNG — shows the upscaling (sharper-than-native edges).
///   psx --hw-upscale <out.png> [scale]
fn hw_upscale(args: &[String]) {
    let out = args.first().map(|s| s.as_str()).unwrap_or("/tmp/cube_upscale.png");
    let scale: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(4);
    let mut psx = Psx::new();
    psx.bus.gpu.capture = true;
    render_cube(&mut psx, 0.6);
    let disp = psx.bus.gpu.display_rect();
    let (rgba, w, h) = hw_renderer::render_once(&psx.bus.gpu.prims, disp, psx.bus.gpu.vram(), scale);
    fs::write(out, encode_png(&rgba, w, h)).unwrap();
    eprintln!("wrote {out} ({w}x{h}, {scale}x internal resolution)");
}

/// Show the upscaling: native (1x) blown up 4x with nearest-neighbour (stays
/// blocky) beside a true 4x internal-resolution render (smooth edges).
fn upscale_compare(out: &str) {
    let mut psx = Psx::new();
    psx.bus.gpu.capture = true;
    render_cube(&mut psx, 0.6);
    let disp = psx.bus.gpu.display_rect();
    let prims = psx.bus.gpu.prims.clone();
    let vram = psx.bus.gpu.vram();
    let (rgba1, w1, _h1) = hw_renderer::render_once(&prims, disp, vram, 1);
    let (rgba4, w4, h4) = hw_renderer::render_once(&prims, disp, vram, 4);

    let sx = w4 / w1; // 4
    let mut up = vec![0u8; w4 * h4 * 4];
    for y in 0..h4 {
        for x in 0..w4 {
            let s = ((y / sx) * w1 + (x / sx)) * 4;
            let d = (y * w4 + x) * 4;
            up[d..d + 4].copy_from_slice(&rgba1[s..s + 4]);
        }
    }
    let sw = w4 * 2;
    let mut out_rgba = vec![0u8; sw * h4 * 4];
    for y in 0..h4 {
        let row = y * sw * 4;
        out_rgba[row..row + w4 * 4].copy_from_slice(&up[y * w4 * 4..(y + 1) * w4 * 4]);
        out_rgba[row + w4 * 4..row + w4 * 8].copy_from_slice(&rgba4[y * w4 * 4..(y + 1) * w4 * 4]);
    }
    fs::write(out, encode_png(&out_rgba, sw, h4)).unwrap();
    eprintln!("wrote {out} ({sw}x{h4}) — left: native x4 (blocky), right: 4x internal res");
}

/// Render the cube through the *hardware* renderer (wgpu, offscreen) and write a
/// PNG — the GPU-rasterized counterpart of the software `--png cube` path.
fn hw_screenshot(out: Option<&str>) {
    let out = out.unwrap_or("/tmp/cube_hw.png");
    let mut psx = Psx::new();
    psx.bus.gpu.capture = true;
    render_cube(&mut psx, 0.6);
    let prims = psx.bus.gpu.prims.clone();
    let disp = psx.bus.gpu.display_rect();
    eprintln!("captured {} primitives; rendering on GPU…", prims.len());
    let (rgba, w, h) = hw_renderer::render_once(&prims, disp, psx.bus.gpu.vram(), 1);
    let png = encode_png(&rgba, w, h);
    fs::write(out, &png).unwrap();
    eprintln!("wrote {out} ({w}x{h}, {} bytes)", png.len());
}

/// Render a scene both ways and stitch them side by side (software | hardware)
/// to show the two backends agree.
fn compare(out: &str, render_fn: impl Fn(&mut Psx)) {
    let mut sw = Psx::new();
    render_fn(&mut sw);
    let f_sw = sw.bus.gpu.get_rgba();

    let mut hw = Psx::new();
    hw.bus.gpu.capture = true;
    render_fn(&mut hw);
    let prims = hw.bus.gpu.prims.clone();
    let (rgba_hw, w, h) = hw_renderer::render_once(&prims, hw.bus.gpu.display_rect(), hw.bus.gpu.vram(), 1);

    let (cw, ch) = (f_sw.width, f_sw.height);
    assert_eq!((w, h), (cw, ch));
    let stitched_w = cw * 2;
    let mut out_rgba = vec![0u8; stitched_w * ch * 4];
    for y in 0..ch {
        let row = y * stitched_w * 4;
        out_rgba[row..row + cw * 4].copy_from_slice(&f_sw.data[y * cw * 4..(y + 1) * cw * 4]);
        out_rgba[row + cw * 4..row + cw * 8].copy_from_slice(&rgba_hw[y * cw * 4..(y + 1) * cw * 4]);
    }
    let png = encode_png(&out_rgba, stitched_w, ch);
    fs::write(out, &png).unwrap();
    eprintln!("wrote {out} ({stitched_w}x{ch}) — left: software rasterizer, right: wgpu hardware");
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
