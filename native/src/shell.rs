//! The native window shell: a winit window presenting the PSX display via
//! `pixels` (wgpu-backed → Metal on macOS, D3D12 on Windows). Each redraw
//! advances the emulator one frame, uploads the RGBA framebuffer as a texture,
//! and presents it. Keyboard maps to the digital controller.
//!
//! This is the software-rasterizer present path: the CPU-produced framebuffer is
//! uploaded and drawn as a fullscreen textured quad by the GPU. The dedicated
//! hardware renderer (which rasterizes PSX primitives on the GPU directly) is a
//! separate backend that can render into this same `pixels` wgpu context.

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

type BoxErr = Box<dyn std::error::Error>;

const SAMPLE_RATE: u32 = 44_100;
const SAMPLES_PER_FRAME: usize = (SAMPLE_RATE / 60) as usize; // 735 (44100/60 exactly)
const FRAME_DUR: Duration = Duration::from_nanos(1_000_000_000 / 60);

/// Native audio out: the emulator pushes stereo samples into a ring buffer that
/// the cpal callback (on its own thread) drains at the device rate. The audio
/// clock effectively paces the emulator to real time.
struct Audio {
    ring: Arc<Mutex<VecDeque<f32>>>,
    _stream: cpal::Stream, // kept alive for the duration of playback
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
                        *s = rb.pop_front().unwrap_or(0.0); // underrun -> silence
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
        // don't let the queue grow unbounded if we ever run ahead (~0.5s cap)
        if rb.len() < SAMPLE_RATE as usize {
            for (&l, &r) in left.iter().zip(right.iter()) {
                rb.push_back(l);
                rb.push_back(r);
            }
        }
    }
}

/// `hw_scale` = 0 uses the software rasterizer; >= 1 uses the hardware renderer
/// at that internal-resolution multiplier. `pure` selects the GPU-resident-VRAM
/// path (no per-frame reseed from the software rasterizer).
pub fn run(source: Source, hw_scale: u32, pure: bool) -> Result<(), BoxErr> {
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("PSX — native")
        .with_inner_size(LogicalSize::new(960.0, 720.0))
        .with_min_inner_size(LogicalSize::new(320.0, 240.0))
        .build(&event_loop)?;

    let mut psx = Psx::new();
    match &source {
        Source::Exe(path) => {
            let bytes = std::fs::read(path)?;
            psx.load_exe(&bytes, DEFAULT_SP);
        }
        Source::Boot { bios, disc } => {
            psx.load_bios(&std::fs::read(bios)?);
            if let Some(d) = disc {
                let bytes = std::fs::read(d)?;
                eprintln!("disc: {} sectors", bytes.len() / 2352);
                psx.load_disc(Disc::new(bytes));
            }
        }
        Source::Cube => {}
    }
    let mut angle = 0.6f64;

    // The pixel buffer starts at the default display size and is resized if the
    // program switches resolution mid-run.
    let (mut bw, mut bh) = (320u32, 240u32);
    let mut pixels = {
        let size = window.inner_size();
        let surface = SurfaceTexture::new(size.width, size.height, &window);
        Pixels::new(bw, bh, surface)?
    };

    // When hw_scale > 0, primitives are rasterized on the GPU (at that internal
    // resolution) instead of presenting the software framebuffer directly.
    let mut hw_renderer = if hw_scale > 0 { Some(HwRenderer::new(hw_scale)) } else { None };

    let audio = Audio::new();
    if audio.is_none() {
        eprintln!("(no audio output device — running silent)");
    }
    let mut next_frame = Instant::now();

    event_loop.run(move |event, _, control_flow| {
        match event {
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => *control_flow = ControlFlow::Exit,
                WindowEvent::Resized(size) => {
                    if pixels.resize_surface(size.width, size.height).is_err() {
                        *control_flow = ControlFlow::Exit;
                    }
                }
                WindowEvent::KeyboardInput {
                    input: KeyboardInput { virtual_keycode: Some(vk), state, .. },
                    ..
                } => {
                    let pressed = state == ElementState::Pressed;
                    if vk == VirtualKeyCode::Escape && pressed {
                        *control_flow = ControlFlow::Exit;
                    }
                    if let Some(mask) = pad_mask(vk) {
                        psx.set_button(mask, pressed);
                    }
                }
                _ => {}
            },
            // Pace to 60 Hz so audio (735 samples/frame) stays at 44100 Hz.
            Event::MainEventsCleared => {
                let now = Instant::now();
                if now >= next_frame {
                    next_frame += FRAME_DUR;
                    if next_frame < now {
                        next_frame = now + FRAME_DUR; // fell behind — don't accumulate lag
                    }
                    window.request_redraw();
                }
                *control_flow = ControlFlow::WaitUntil(next_frame);
            }
            Event::RedrawRequested(_) => {
                // advance exactly one emulated frame and get its video
                let (data, w, h): (Vec<u8>, usize, usize) = if let Some(r) = &mut hw_renderer {
                    // hardware path: capture primitives (the software rasterizer
                    // keeps VRAM current), then rasterize them on the GPU.
                    psx.bus.gpu.prims.clear();
                    psx.bus.gpu.capture = true;
                    match &source {
                        Source::Cube => {
                            render_cube(&mut psx, angle);
                            angle += 0.03;
                        }
                        _ => {
                            psx.run_frame();
                        }
                    }
                    let disp = psx.bus.gpu.display_rect();
                    if pure {
                        r.render_pure(&psx.bus.gpu.prims, disp)
                    } else {
                        r.render(&psx.bus.gpu.prims, disp, psx.bus.gpu.vram())
                    }
                } else {
                    let frame = match &source {
                        Source::Cube => {
                            render_cube(&mut psx, angle);
                            angle += 0.03;
                            psx.bus.gpu.get_rgba()
                        }
                        _ => psx.run_frame(),
                    };
                    (frame.data, frame.width, frame.height)
                };

                // synthesize this frame's audio and queue it
                if let Some(a) = &audio {
                    let mut l = [0f32; SAMPLES_PER_FRAME];
                    let mut r = [0f32; SAMPLES_PER_FRAME];
                    psx.bus.spu.mix(&mut l, &mut r);
                    a.push(&l, &r);
                }

                if w as u32 != bw || h as u32 != bh {
                    bw = w as u32;
                    bh = h as u32;
                    let _ = pixels.resize_buffer(bw, bh);
                }
                pixels.frame_mut().copy_from_slice(&data);
                if pixels.render().is_err() {
                    *control_flow = ControlFlow::Exit;
                }
            }
            _ => {}
        }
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
