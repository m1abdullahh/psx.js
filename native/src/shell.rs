//! The native window shell: an egui launcher (Load BIOS / Load Game / Start)
//! that hands off to the running emulator, presented via `pixels` (wgpu →
//! Metal on macOS). The emulator display is a software or hardware (hybrid /
//! pure GPU-VRAM) framebuffer; egui is drawn on top of the pixels surface.

use crate::hw_renderer::HwRenderer;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use pixels::{Pixels, SurfaceTexture};
use psx::demo::render_cube;
use psx::disc::Disc;
use psx::exe::DEFAULT_SP;
use psx::psx::Psx;
use psx::sio::pad;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use winit::dpi::LogicalSize;
use winit::event::{ElementState, Event, KeyboardInput, VirtualKeyCode, WindowEvent};
use winit::event_loop::{ControlFlow, EventLoop};
use winit::window::WindowBuilder;

pub enum Source {
    Cube,
    Exe(String),
    Boot { bios: String, disc: Option<String> },
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Software,
    Hybrid,
    Pure,
}
impl Mode {
    fn label(&self) -> &'static str {
        match self {
            Mode::Software => "Software",
            Mode::Hybrid => "Hardware",
            Mode::Pure => "Pure-GPU",
        }
    }
}

type BoxErr = Box<dyn std::error::Error>;

const SAMPLE_RATE: u32 = 44_100;
const SAMPLES_PER_FRAME: usize = (SAMPLE_RATE / 60) as usize; // 735
const FRAME_DUR: Duration = Duration::from_nanos(1_000_000_000 / 60);

/// Native audio out: the emulator pushes stereo samples into a ring buffer that
/// the cpal callback drains at the device rate.
struct Audio {
    ring: Arc<Mutex<VecDeque<f32>>>,
    _stream: cpal::Stream,
}
impl Audio {
    fn new() -> Option<Audio> {
        let device = cpal::default_host().default_output_device()?;
        let config = cpal::StreamConfig {
            channels: 2,
            sample_rate: cpal::SampleRate(SAMPLE_RATE),
            buffer_size: cpal::BufferSize::Default,
        };
        let ring = Arc::new(Mutex::new(VecDeque::<f32>::with_capacity(SAMPLE_RATE as usize)));
        let ring_cb = ring.clone();
        let stream = device
            .build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    let mut rb = ring_cb.lock().unwrap();
                    for s in data.iter_mut() {
                        *s = rb.pop_front().unwrap_or(0.0);
                    }
                },
                move |err| eprintln!("audio stream error: {err}"),
                None,
            )
            .ok()?;
        stream.play().ok()?;
        Some(Audio { ring, _stream: stream })
    }
    fn push(&self, left: &[f32], right: &[f32]) {
        let mut rb = self.ring.lock().unwrap();
        if rb.len() < SAMPLE_RATE as usize {
            for (&l, &r) in left.iter().zip(right.iter()) {
                rb.push_back(l);
                rb.push_back(r);
            }
        }
    }
}

fn load_psx(source: &Source) -> Result<Psx, BoxErr> {
    let mut psx = Psx::new();
    match source {
        Source::Exe(path) => {
            psx.load_exe(&std::fs::read(path)?, DEFAULT_SP);
        }
        Source::Boot { bios, disc } => {
            psx.load_bios(&std::fs::read(bios)?);
            if let Some(d) = disc {
                psx.load_disc(Disc::new(std::fs::read(d)?));
            }
        }
        Source::Cube => {}
    };
    Ok(psx)
}

fn short_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Run the app. `source = None` shows the launcher; `Some(_)` (CLI) starts
/// straight into the emulator. `hw_scale` = 0 => software; `pure` => GPU-VRAM.
pub fn run(source: Option<Source>, hw_scale: u32, pure: bool) -> Result<(), BoxErr> {
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("PSX")
        .with_inner_size(LogicalSize::new(960.0, 720.0))
        .with_min_inner_size(LogicalSize::new(320.0, 240.0))
        .build(&event_loop)?;

    let (mut bw, mut bh) = (320u32, 240u32);
    let mut pixels = {
        let size = window.inner_size();
        let surface = SurfaceTexture::new(size.width, size.height, &window);
        Pixels::new(bw, bh, surface)?
    };

    // egui
    let egui_ctx = egui::Context::default();
    let mut egui_state = egui_winit::State::new(&event_loop);
    egui_state.set_pixels_per_point(window.scale_factor() as f32);
    let mut egui_renderer = egui_wgpu::Renderer::new(pixels.device(), pixels.render_texture_format(), None, 1);

    let audio = Audio::new();
    let mut next_frame = Instant::now();

    // Emulator + renderer state.
    let mut angle = 0.6f64;
    let mut scale = hw_scale.max(1);
    let mut mode = if hw_scale == 0 {
        Mode::Software
    } else if pure {
        Mode::Pure
    } else {
        Mode::Hybrid
    };
    let mut hw: Option<HwRenderer> = None;

    // Launcher state.
    let mut source: Option<Source> = source;
    let mut psx: Option<Psx> = None;
    let mut bios_path: Option<String> = None;
    let mut disc_path: Option<String> = None;
    let mut status = String::new();

    // CLI-provided source: load immediately.
    if let Some(src) = &source {
        match load_psx(src) {
            Ok(p) => {
                psx = Some(p);
                if mode != Mode::Software {
                    hw = Some(HwRenderer::new(scale));
                }
            }
            Err(e) => status = format!("load error: {e}"),
        }
    }

    event_loop.run(move |event, _, control_flow| {
        match event {
            Event::WindowEvent { event, .. } => {
                let resp = egui_state.on_event(&egui_ctx, &event);
                match event {
                    WindowEvent::CloseRequested => *control_flow = ControlFlow::Exit,
                    WindowEvent::Resized(size) => {
                        let _ = pixels.resize_surface(size.width, size.height);
                    }
                    WindowEvent::KeyboardInput {
                        input: KeyboardInput { virtual_keycode: Some(vk), state, .. },
                        ..
                    } if psx.is_some() && !resp.consumed => {
                        let pressed = state == ElementState::Pressed;
                        if pressed {
                            use VirtualKeyCode as V;
                            match vk {
                                V::Escape => {
                                    // back to the launcher
                                    psx = None;
                                    window.set_title("PSX");
                                }
                                V::F1 => mode = Mode::Software,
                                V::F2 => {
                                    if hw.is_none() {
                                        hw = Some(HwRenderer::new(scale));
                                    }
                                    mode = Mode::Hybrid;
                                }
                                V::F3 => {
                                    let r = hw.get_or_insert_with(|| HwRenderer::new(scale));
                                    if let Some(p) = &psx {
                                        r.seed(p.bus.gpu.vram());
                                    }
                                    mode = Mode::Pure;
                                }
                                V::Key1 | V::Key2 | V::Key3 | V::Key4 | V::Key5 => {
                                    let ns = match vk {
                                        V::Key1 => 1,
                                        V::Key2 => 2,
                                        V::Key3 => 3,
                                        V::Key4 => 4,
                                        _ => 5,
                                    };
                                    if ns != scale {
                                        scale = ns;
                                        if mode != Mode::Software {
                                            let mut r = HwRenderer::new(scale);
                                            if mode == Mode::Pure {
                                                if let Some(p) = &psx {
                                                    r.seed(p.bus.gpu.vram());
                                                }
                                            }
                                            hw = Some(r);
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        if let Some(mask) = pad_mask(vk) {
                            if let Some(p) = &mut psx {
                                p.set_button(mask, pressed);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::MainEventsCleared => {
                let now = Instant::now();
                if now >= next_frame {
                    next_frame += FRAME_DUR;
                    if next_frame < now {
                        next_frame = now + FRAME_DUR;
                    }
                    window.request_redraw();
                }
                *control_flow = ControlFlow::WaitUntil(next_frame);
            }
            Event::RedrawRequested(_) => {
                // ---- advance the emulator (if playing) and fill the pixel buffer
                if let Some(p) = &mut psx {
                    p.bus.gpu.capture = mode != Mode::Software;
                    let (data, w, h): (Vec<u8>, usize, usize) = if mode == Mode::Software {
                        let frame = match &source {
                            Some(Source::Cube) => {
                                render_cube(p, angle);
                                angle += 0.03;
                                p.bus.gpu.get_rgba()
                            }
                            _ => p.run_frame(),
                        };
                        (frame.data, frame.width, frame.height)
                    } else {
                        p.bus.gpu.prims.clear();
                        match &source {
                            Some(Source::Cube) => {
                                render_cube(p, angle);
                                angle += 0.03;
                            }
                            _ => {
                                p.run_frame();
                            }
                        }
                        let disp = p.bus.gpu.display_rect();
                        let r = hw.as_mut().unwrap();
                        if mode == Mode::Pure {
                            r.render_pure(&p.bus.gpu.prims, disp)
                        } else {
                            r.render(&p.bus.gpu.prims, disp, p.bus.gpu.vram())
                        }
                    };
                    if let Some(a) = &audio {
                        let mut l = [0f32; SAMPLES_PER_FRAME];
                        let mut r = [0f32; SAMPLES_PER_FRAME];
                        p.bus.spu.mix(&mut l, &mut r);
                        a.push(&l, &r);
                    }
                    if w as u32 != bw || h as u32 != bh {
                        bw = w as u32;
                        bh = h as u32;
                        let _ = pixels.resize_buffer(bw, bh);
                    }
                    pixels.frame_mut().copy_from_slice(&data);
                    window.set_title(&format!(
                        "PSX — {} {}x   [F1 SW · F2 HW · F3 Pure · 1-5 scale · Esc menu]",
                        mode.label(),
                        scale
                    ));
                } else {
                    // launcher: dark background behind the egui panel
                    for px in pixels.frame_mut().chunks_exact_mut(4) {
                        px.copy_from_slice(&[16, 18, 26, 255]);
                    }
                }

                // ---- egui (launcher UI, only when not playing)
                let mut start = false;
                let raw_input = egui_state.take_egui_input(&window);
                let full_output = egui_ctx.run(raw_input, |ctx| {
                    if psx.is_none() {
                        launcher_ui(ctx, &mut bios_path, &mut disc_path, &status, &mut start);
                    }
                });
                egui_state.handle_platform_output(&window, &egui_ctx, full_output.platform_output);
                let paint_jobs = egui_ctx.tessellate(full_output.shapes);
                let tdelta = full_output.textures_delta;

                if start {
                    if let Some(bios) = bios_path.clone() {
                        let src = Source::Boot { bios, disc: disc_path.clone() };
                        match load_psx(&src) {
                            Ok(p) => {
                                psx = Some(p);
                                if mode != Mode::Software {
                                    hw = Some(HwRenderer::new(scale));
                                }
                                source = Some(src);
                                status.clear();
                            }
                            Err(e) => status = format!("load error: {e}"),
                        }
                    }
                }

                // ---- present (pixel buffer + egui) on the surface
                let size = window.inner_size();
                let descriptor = egui_wgpu::renderer::ScreenDescriptor {
                    size_in_pixels: [size.width, size.height],
                    pixels_per_point: egui_ctx.pixels_per_point(),
                };
                let render_result = pixels.render_with(|encoder, render_target, context| {
                    context.scaling_renderer.render(encoder, render_target);
                    for (id, image_delta) in &tdelta.set {
                        egui_renderer.update_texture(&context.device, &context.queue, *id, image_delta);
                    }
                    egui_renderer.update_buffers(&context.device, &context.queue, encoder, &paint_jobs, &descriptor);
                    {
                        let mut rpass = encoder.begin_render_pass(&pixels::wgpu::RenderPassDescriptor {
                            label: Some("egui"),
                            color_attachments: &[Some(pixels::wgpu::RenderPassColorAttachment {
                                view: render_target,
                                resolve_target: None,
                                ops: pixels::wgpu::Operations { load: pixels::wgpu::LoadOp::Load, store: true },
                            })],
                            depth_stencil_attachment: None,
                        });
                        egui_renderer.render(&mut rpass, &paint_jobs, &descriptor);
                    }
                    for id in &tdelta.free {
                        egui_renderer.free_texture(id);
                    }
                    Ok(())
                });
                if render_result.is_err() {
                    *control_flow = ControlFlow::Exit;
                }
            }
            _ => {}
        }
    });
}

/// The launcher screen.
fn launcher_ui(ctx: &egui::Context, bios: &mut Option<String>, disc: &mut Option<String>, status: &str, start: &mut bool) {
    egui::CentralPanel::default().show(ctx, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(48.0);
            ui.label(egui::RichText::new("PSX").size(64.0).strong().color(egui::Color32::from_rgb(120, 180, 255)));
            ui.label(egui::RichText::new("a native PlayStation emulator").size(16.0).color(egui::Color32::GRAY));
            ui.add_space(36.0);

            if ui.add(egui::Button::new(egui::RichText::new("Load BIOS ROM…").size(20.0)).min_size(egui::vec2(280.0, 44.0))).clicked() {
                if let Some(p) = rfd::FileDialog::new()
                    .set_title("Select a PlayStation BIOS ROM")
                    .add_filter("BIOS ROM", &["bin", "BIN", "rom", "ROM"])
                    .pick_file()
                {
                    *bios = Some(p.to_string_lossy().into_owned());
                }
            }
            ui.label(match bios {
                Some(p) => egui::RichText::new(short_name(p)).color(egui::Color32::LIGHT_GREEN),
                None => egui::RichText::new("no BIOS loaded").color(egui::Color32::DARK_GRAY),
            });
            ui.add_space(12.0);

            if ui.add(egui::Button::new(egui::RichText::new("Load Game…").size(20.0)).min_size(egui::vec2(280.0, 44.0))).clicked() {
                if let Some(p) = rfd::FileDialog::new()
                    .set_title("Select a game disc image (.bin)")
                    .add_filter("Disc image", &["bin", "BIN", "img", "IMG", "iso", "ISO"])
                    .pick_file()
                {
                    *disc = Some(p.to_string_lossy().into_owned());
                }
            }
            ui.label(match disc {
                Some(p) => egui::RichText::new(short_name(p)).color(egui::Color32::LIGHT_GREEN),
                None => egui::RichText::new("no game — boots BIOS only").color(egui::Color32::DARK_GRAY),
            });
            ui.add_space(28.0);

            ui.add_enabled_ui(bios.is_some(), |ui| {
                if ui.add(egui::Button::new(egui::RichText::new("▶  Start").size(24.0).strong()).min_size(egui::vec2(200.0, 52.0))).clicked() {
                    *start = true;
                }
            });
            if !status.is_empty() {
                ui.add_space(12.0);
                ui.colored_label(egui::Color32::from_rgb(255, 120, 120), status);
            }
            ui.add_space(24.0);
            ui.label(egui::RichText::new("Controls: arrows = D-pad · X/Z/S/A = ✕▢◯△ · Enter = Start · Esc = menu").size(12.0).color(egui::Color32::DARK_GRAY));
        });
    });
}

/// Map a keyboard key to a digital-pad button mask.
fn pad_mask(vk: VirtualKeyCode) -> Option<u32> {
    use VirtualKeyCode as V;
    Some(match vk {
        V::Up => pad::UP,
        V::Down => pad::DOWN,
        V::Left => pad::LEFT,
        V::Right => pad::RIGHT,
        V::X => pad::CROSS,
        V::Z => pad::SQUARE,
        V::S => pad::CIRCLE,
        V::A => pad::TRIANGLE,
        V::Return => pad::START,
        V::RShift | V::LShift => pad::SELECT,
        V::Q => pad::L1,
        V::W => pad::R1,
        _ => return None,
    })
}
