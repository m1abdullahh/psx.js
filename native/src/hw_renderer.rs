//! Hardware renderer: rasterize captured PSX primitives on the GPU via wgpu
//! (Metal on macOS / D3D12 on Windows), offscreen.
//!
//! VRAM is uploaded as an integer texture (`r16uint`) that the fragment shader
//! samples directly, doing the PSX texture decode — 4-bit / 8-bit CLUT (palette)
//! lookups and 15-bit direct — on the GPU. Per-primitive state (texture page,
//! CLUT, window, depth, draw-area clip, flags) lives in a storage buffer indexed
//! by a per-vertex primitive id; the draw-area clip is enforced by discarding
//! fragments. Primitives draw one at a time so each can select the blend pipeline
//! for its PSX semi-transparency mode (0: B/2+F/2, 1: B+F, 2: B-F, 3: B+F/4).
//!
//! `HwRenderer` keeps the device/pipelines/textures alive for reuse (the live
//! window renders every frame); `render_once` is a convenience for one-shot
//! screenshots. Not yet handled: per-pixel texture semi-transparency (STP bit;
//! semi primitives blend as a whole) and mid-frame render-to-texture (VRAM is
//! snapshotted per render). Results are read back to the CPU; presenting to the
//! surface directly (no readback) is a later optimization.

use pixels::wgpu;
use psx::gpu::{HwPrim, TexParams};

const VRAM_W: u32 = 1024;
const VRAM_H: u32 = 512;

const SHADER: &str = r#"
struct Prim {
    clip: vec4<i32>,      // x0, y0, x1, y1 (inclusive)
    texpage: vec2<i32>,
    clut: vec2<i32>,
    win_mask: vec2<i32>,
    win_off: vec2<i32>,
    depth: u32,           // 0=4bit CLUT, 1=8bit CLUT, else 15bit direct
    flags: u32,           // bit0 textured, bit1 raw
    _r: u32,
    _pad: u32,
};

struct Config {
    scale: u32, // internal-resolution multiplier (1 = native)
    _p0: u32,
    _p1: u32,
    _p2: u32,
};

@group(0) @binding(0) var vram: texture_2d<u32>;
@group(0) @binding(1) var<storage, read> prims: array<Prim>;
@group(0) @binding(2) var<uniform> config: Config;

struct VSOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) @interpolate(flat) prim_idx: u32,
};

@vertex
fn vs(@location(0) pos: vec2<f32>, @location(1) color: vec3<f32>,
      @location(2) uv: vec2<f32>, @location(3) prim_idx: u32) -> VSOut {
    var o: VSOut;
    o.pos = vec4<f32>(pos.x / 512.0 - 1.0, 1.0 - pos.y / 256.0, 0.0, 1.0);
    o.color = color;
    o.uv = uv;
    o.prim_idx = prim_idx;
    return o;
}

fn vram_load(x: i32, y: i32) -> u32 {
    return textureLoad(vram, vec2<i32>(x & 1023, y & 511), 0).r;
}

// Seed the target from persistent VRAM (15-bit BGR555 -> RGB), matching the
// software present. A fullscreen triangle; each fragment copies one VRAM texel.
@vertex
fn blit_vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    var p = array<vec2<f32>, 3>(vec2<f32>(-1.0, -3.0), vec2<f32>(-1.0, 1.0), vec2<f32>(3.0, 1.0));
    return vec4<f32>(p[vi], 0.0, 1.0);
}
@fragment
fn blit_fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = vram_load(i32(pos.x) / i32(config.scale), i32(pos.y) / i32(config.scale));
    let r = f32((px & 0x1fu) << 3u) / 255.0;
    let g = f32(((px >> 5u) & 0x1fu) << 3u) / 255.0;
    let b = f32(((px >> 10u) & 0x1fu) << 3u) / 255.0;
    return vec4<f32>(r, g, b, 1.0);
}

@fragment
fn fs(in: VSOut) -> @location(0) vec4<f32> {
    let p = prims[in.prim_idx];

    // flag bit 2: blit this fragment straight from VRAM (a CPU→VRAM upload
    // applied to the persistent display target in the pure path).
    if ((p.flags & 4u) != 0u) {
        let bx = i32(floor(in.pos.x)) / i32(config.scale);
        let by = i32(floor(in.pos.y)) / i32(config.scale);
        let wv = vram_load(bx, by);
        return vec4<f32>(
            f32((wv & 0x1fu) << 3u) / 255.0,
            f32(((wv >> 5u) & 0x1fu) << 3u) / 255.0,
            f32(((wv >> 10u) & 0x1fu) << 3u) / 255.0,
            1.0,
        );
    }

    // fragment position is in upscaled pixels; the clip rect is in native VRAM.
    let px = i32(floor(in.pos.x)) / i32(config.scale);
    let py = i32(floor(in.pos.y)) / i32(config.scale);
    if (px < p.clip.x || px > p.clip.z || py < p.clip.y || py > p.clip.w) {
        discard;
    }

    var rgb = in.color;
    if ((p.flags & 1u) != 0u) {
        var u = i32(in.uv.x) & 0xff;
        var v = i32(in.uv.y) & 0xff;
        u = (u & ~p.win_mask.x) | (p.win_off.x & p.win_mask.x);
        v = (v & ~p.win_mask.y) | (p.win_off.y & p.win_mask.y);

        var texel: u32;
        if (p.depth == 0u) {
            let word = vram_load(p.texpage.x + (u >> 2u), p.texpage.y + v);
            let idx = (word >> (u32(u & 3) * 4u)) & 0xfu;
            texel = vram_load(p.clut.x + i32(idx), p.clut.y);
        } else if (p.depth == 1u) {
            let word = vram_load(p.texpage.x + (u >> 1u), p.texpage.y + v);
            let idx = (word >> (u32(u & 1) * 8u)) & 0xffu;
            texel = vram_load(p.clut.x + i32(idx), p.clut.y);
        } else {
            texel = vram_load(p.texpage.x + u, p.texpage.y + v);
        }

        if (texel == 0u) {
            discard;
        }
        let tr = f32((texel & 0x1fu) << 3u);
        let tg = f32(((texel >> 5u) & 0x1fu) << 3u);
        let tb = f32(((texel >> 10u) & 0x1fu) << 3u);
        if ((p.flags & 2u) != 0u) {
            rgb = vec3<f32>(tr, tg, tb) / 255.0; // raw
        } else {
            let m = vec3<f32>(tr, tg, tb) * (in.color * 255.0) / 128.0;
            rgb = min(m, vec3<f32>(255.0)) / 255.0;
        }
    }
    return vec4<f32>(rgb, 1.0);
}
"#;

/// Pack 8-bit r,g,b into a 15-bit BGR555 word.
fn to555_u16(r: u8, g: u8, b: u8) -> u16 {
    (((b as u16 >> 3) & 0x1f) << 10) | (((g as u16 >> 3) & 0x1f) << 5) | ((r as u16 >> 3) & 0x1f)
}

fn push_f32(b: &mut Vec<u8>, x: f32) {
    b.extend_from_slice(&x.to_le_bytes());
}
fn push_i32(b: &mut Vec<u8>, x: i32) {
    b.extend_from_slice(&x.to_le_bytes());
}
fn push_u32(b: &mut Vec<u8>, x: u32) {
    b.extend_from_slice(&x.to_le_bytes());
}
fn push_vert(b: &mut Vec<u8>, x: f32, y: f32, col: [f32; 3], u: f32, v: f32, idx: u32) {
    push_f32(b, x);
    push_f32(b, y);
    push_f32(b, col[0]);
    push_f32(b, col[1]);
    push_f32(b, col[2]);
    push_f32(b, u);
    push_f32(b, v);
    push_u32(b, idx);
}
fn emit_params(b: &mut Vec<u8>, clip: [i32; 4], tex: Option<&TexParams>) {
    for c in clip {
        push_i32(b, c);
    }
    match tex {
        Some(t) => {
            push_i32(b, t.texpage[0]);
            push_i32(b, t.texpage[1]);
            push_i32(b, t.clut[0]);
            push_i32(b, t.clut[1]);
            push_i32(b, t.win_mask[0]);
            push_i32(b, t.win_mask[1]);
            push_i32(b, t.win_off[0]);
            push_i32(b, t.win_off[1]);
            push_u32(b, t.depth);
            push_u32(b, 1u32 | if t.raw { 2 } else { 0 });
            push_u32(b, 0);
            push_u32(b, 0);
        }
        None => {
            for _ in 0..12 {
                push_u32(b, 0); // untextured (flags = 0)
            }
        }
    }
}

/// Full-clip params with only the BLIT flag set (a VRAM→display region blit).
fn emit_params_blit(b: &mut Vec<u8>) {
    push_i32(b, 0);
    push_i32(b, 0);
    push_i32(b, (VRAM_W - 1) as i32);
    push_i32(b, (VRAM_H - 1) as i32);
    for _ in 0..8 {
        push_u32(b, 0); // texpage, clut, win_mask, win_off
    }
    push_u32(b, 0); // depth
    push_u32(b, 4); // flags = BLIT
    push_u32(b, 0);
    push_u32(b, 0);
}

/// Flatten Fill/Tri primitives into a vertex buffer, per-primitive params, and a
/// draw list. With `include_uploads`, CPU→VRAM uploads become VRAM-blit quads
/// (for the pure path's persistent display target); otherwise Upload/Copy don't
/// draw (they only modify VRAM).
fn flatten(prims: &[HwPrim], include_uploads: bool) -> (Vec<u8>, Vec<u8>, Vec<(u32, u32, bool, u32)>) {
    let mut verts: Vec<u8> = Vec::new();
    let mut params: Vec<u8> = Vec::new();
    let mut draws: Vec<(u32, u32, bool, u32)> = Vec::new();
    let mut prim_count = 0u32;
    let mut vert_count = 0u32;
    for prim in prims {
        match prim {
            HwPrim::Upload { x, y, w, h, .. } if include_uploads => {
                let (idx, start) = (prim_count, vert_count);
                emit_params_blit(&mut params);
                let (x0, y0, x1, y1) = (*x as f32, *y as f32, (*x + *w) as f32, (*y + *h) as f32);
                for (vx, vy) in [(x0, y0), (x1, y0), (x0, y1), (x1, y0), (x1, y1), (x0, y1)] {
                    push_vert(&mut verts, vx, vy, [0.0, 0.0, 0.0], 0.0, 0.0, idx);
                    vert_count += 1;
                }
                draws.push((start, 6, false, 0));
                prim_count += 1;
            }
            HwPrim::Fill { x, y, w, h, r, g, b } => {
                let (idx, start) = (prim_count, vert_count);
                emit_params(&mut params, [0, 0, (VRAM_W - 1) as i32, (VRAM_H - 1) as i32], None);
                let col = [*r as f32 / 255.0, *g as f32 / 255.0, *b as f32 / 255.0];
                let (x0, y0, x1, y1) = (*x as f32, *y as f32, (*x + *w) as f32, (*y + *h) as f32);
                for (vx, vy) in [(x0, y0), (x1, y0), (x0, y1), (x1, y0), (x1, y1), (x0, y1)] {
                    push_vert(&mut verts, vx, vy, col, 0.0, 0.0, idx);
                    vert_count += 1;
                }
                draws.push((start, 6, false, 0));
                prim_count += 1;
            }
            HwPrim::Tri { v, clip, tex, semi, semi_mode } => {
                let (idx, start) = (prim_count, vert_count);
                emit_params(&mut params, *clip, tex.as_ref());
                for hv in v.iter() {
                    let col = [hv.r as f32 / 255.0, hv.g as f32 / 255.0, hv.b as f32 / 255.0];
                    push_vert(&mut verts, hv.x as f32, hv.y as f32, col, hv.u as f32, hv.v as f32, idx);
                    vert_count += 1;
                }
                draws.push((start, 3, *semi, *semi_mode & 3));
                prim_count += 1;
            }
            HwPrim::Upload { .. } | HwPrim::Copy { .. } => {}
        }
    }
    if params.is_empty() {
        emit_params(&mut params, [0, 0, 0, 0], None);
    }
    if verts.is_empty() {
        push_vert(&mut verts, 0.0, 0.0, [0.0, 0.0, 0.0], 0.0, 0.0, 0);
    }
    (verts, params, draws)
}

/// wgpu blend state for a PSX semi-transparency mode. Modes 0/3 use the render
/// pass blend constant (0.5 / 0.25), set per draw.
fn blend_for(mode: u32) -> wgpu::BlendState {
    use wgpu::{BlendComponent, BlendFactor as F, BlendOperation as Op, BlendState};
    let color = match mode {
        0 => BlendComponent { src_factor: F::Constant, dst_factor: F::OneMinusConstant, operation: Op::Add },
        1 => BlendComponent { src_factor: F::One, dst_factor: F::One, operation: Op::Add },
        2 => BlendComponent { src_factor: F::One, dst_factor: F::One, operation: Op::ReverseSubtract },
        _ => BlendComponent { src_factor: F::Constant, dst_factor: F::One, operation: Op::Add },
    };
    BlendState { color, alpha: BlendComponent::REPLACE }
}

pub struct HwRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    target: wgpu::Texture,
    target_view: wgpu::TextureView,
    vram_tex: wgpu::Texture,
    vram_view: wgpu::TextureView,
    copy_temp: wgpu::Texture, // intermediate for VRAM->VRAM copies
    bgl: wgpu::BindGroupLayout,
    pipelines: [wgpu::RenderPipeline; 5], // [opaque, mode0, mode1, mode2, mode3]
    blit_pipeline: wgpu::RenderPipeline,  // seeds the target from persistent VRAM
    config_buf: wgpu::Buffer,
    readback: wgpu::Buffer,
    scale: u32,          // internal-resolution multiplier
    initialized: bool,   // pure path: has the persistent target been cleared once
}

impl HwRenderer {
    pub fn new(scale: u32) -> Self {
        let scale = scale.max(1);
        let (tw, th) = (VRAM_W * scale, VRAM_H * scale);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::all(),
            ..Default::default()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .expect("no wgpu adapter");
        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("psx-hw"),
                features: wgpu::Features::empty(),
                limits: wgpu::Limits::default(),
            },
            None,
        ))
        .expect("no wgpu device");

        // Render target is the upscaled framebuffer (native VRAM * scale).
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("target"),
            size: wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());

        let vram_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("vram"),
            size: wgpu::Extent3d { width: VRAM_W, height: VRAM_H, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let vram_view = vram_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let copy_temp = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("copy-temp"),
            size: wgpu::Extent3d { width: VRAM_W, height: VRAM_H, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Uint,
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let config_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("config"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&config_buf, 0, &[scale, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("psx-hw-shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&bgl],
            push_constant_ranges: &[],
        });
        let make = |blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("psx-hw-pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: "vs",
                    buffers: &[wgpu::VertexBufferLayout {
                        array_stride: 32,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &[
                            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 },
                            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 8, shader_location: 1 },
                            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 20, shader_location: 2 },
                            wgpu::VertexAttribute { format: wgpu::VertexFormat::Uint32, offset: 28, shader_location: 3 },
                        ],
                    }],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: "fs",
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview: None,
            })
        };
        let pipelines = [
            make(wgpu::BlendState::REPLACE),
            make(blend_for(0)),
            make(blend_for(1)),
            make(blend_for(2)),
            make(blend_for(3)),
        ];

        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("psx-hw-blit"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: "blit_vs", buffers: &[] },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: "blit_fs",
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
        });

        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (tw * 4 * th) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        HwRenderer {
            device, queue, target, target_view, vram_tex, vram_view, copy_temp, bgl, pipelines, blit_pipeline, config_buf, readback, scale,
            initialized: false,
        }
    }

    /// Render `prims` (sampling `vram` for textures) and return the RGBA bytes of
    /// the display window `[x, y, w, h]`, plus its width and height.
    pub fn render(&mut self, prims: &[HwPrim], disp: [i32; 4], vram: &[u16]) -> (Vec<u8>, usize, usize) {
        // Update the VRAM sample texture.
        let vram_bytes: Vec<u8> = vram.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.queue.write_texture(
            wgpu::ImageCopyTexture {
                texture: &self.vram_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &vram_bytes,
            wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(VRAM_W * 2), rows_per_image: Some(VRAM_H) },
            wgpu::Extent3d { width: VRAM_W, height: VRAM_H, depth_or_array_layers: 1 },
        );

        // Flatten primitives (Fill/Tri; Upload/Copy affect VRAM only). The hybrid
        // path seeds the target from the full VRAM blit each frame.
        let (verts, params, draws) = flatten(prims, false);
        self.draw_frame(&verts, &params, &draws, true, true);
        self.read_display(disp)
    }

    /// Maintain VRAM entirely on the GPU from captured operations and render —
    /// the "pure" path (no per-frame reseed from the software rasterizer). VRAM
    /// persists across calls; the display is blit(VRAM) + this frame's geometry.
    pub fn render_pure(&mut self, ops: &[HwPrim], disp: [i32; 4]) -> (Vec<u8>, usize, usize) {
        self.render_current(ops, disp)
    }

    /// Render using the VRAM already resident on the GPU (does not apply ops).
    /// Used when ops were accumulated separately (e.g. across a boot). The pure
    /// path keeps the display target persistent across frames (drawn content
    /// stays until the game overwrites it) and blits uploads region-by-region.
    pub fn render_current(&mut self, ops: &[HwPrim], disp: [i32; 4]) -> (Vec<u8>, usize, usize) {
        self.accumulate(ops);
        self.read_display(disp)
    }

    /// Apply the VRAM-writing operations (uploads, fills, copies) to the GPU VRAM
    /// texture. Draws are not applied here (they render to the display target).
    pub fn apply_ops(&mut self, ops: &[HwPrim]) {
        for op in ops {
            match op {
                HwPrim::Upload { x, y, w, h, data } => self.write_vram_region(*x, *y, *w, *h, data),
                HwPrim::Fill { x, y, w, h, r, g, b } => {
                    let color = to555_u16(*r, *g, *b);
                    let solid = vec![color; ((*w).max(0) * (*h).max(0)) as usize];
                    self.write_vram_region(*x, *y, *w, *h, &solid);
                }
                HwPrim::Copy { sx, sy, dx, dy, w, h } => self.copy_vram_region(*sx, *sy, *dx, *dy, *w, *h),
                HwPrim::Tri { .. } => {}
            }
        }
    }

    fn write_vram_region(&self, x: i32, y: i32, w: i32, h: i32, data: &[u16]) {
        if x < 0 || y < 0 || w <= 0 || h <= 0 {
            return;
        }
        let (x, y, ow) = (x as u32, y as u32, w as u32);
        if x >= VRAM_W || y >= VRAM_H || data.len() < (ow * h as u32) as usize {
            return;
        }
        let cw = ow.min(VRAM_W - x);
        let ch = (h as u32).min(VRAM_H - y);
        let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.queue.write_texture(
            wgpu::ImageCopyTexture {
                texture: &self.vram_tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &bytes,
            wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(ow * 2), rows_per_image: Some(h as u32) },
            wgpu::Extent3d { width: cw, height: ch, depth_or_array_layers: 1 },
        );
    }

    fn copy_vram_region(&self, sx: i32, sy: i32, dx: i32, dy: i32, w: i32, h: i32) {
        if sx < 0 || sy < 0 || dx < 0 || dy < 0 || w <= 0 || h <= 0 {
            return;
        }
        let (sx, sy, dx, dy) = (sx as u32, sy as u32, dx as u32, dy as u32);
        let w = (w as u32).min(VRAM_W - sx.min(VRAM_W)).min(VRAM_W - dx.min(VRAM_W));
        let h = (h as u32).min(VRAM_H - sy.min(VRAM_H)).min(VRAM_H - dy.min(VRAM_H));
        if w == 0 || h == 0 {
            return;
        }
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        let src = wgpu::ImageCopyTexture {
            texture: &self.vram_tex,
            mip_level: 0,
            origin: wgpu::Origin3d { x: sx, y: sy, z: 0 },
            aspect: wgpu::TextureAspect::All,
        };
        let tmp = wgpu::ImageCopyTexture {
            texture: &self.copy_temp,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        };
        let dst = wgpu::ImageCopyTexture {
            texture: &self.vram_tex,
            mip_level: 0,
            origin: wgpu::Origin3d { x: dx, y: dy, z: 0 },
            aspect: wgpu::TextureAspect::All,
        };
        let size = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        enc.copy_texture_to_texture(src, tmp, size);
        enc.copy_texture_to_texture(
            wgpu::ImageCopyTexture { texture: &self.copy_temp, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            dst,
            size,
        );
        self.queue.submit(std::iter::once(enc.finish()));
    }

    /// Load a full VRAM snapshot onto the GPU and paint the persistent display
    /// target from it. Lets the pure path be switched on mid-run (it then
    /// accumulates from this state instead of starting empty).
    pub fn seed(&mut self, vram: &[u16]) {
        let bytes: Vec<u8> = vram.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.queue.write_texture(
            wgpu::ImageCopyTexture {
                texture: &self.vram_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &bytes,
            wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(VRAM_W * 2), rows_per_image: Some(VRAM_H) },
            wgpu::Extent3d { width: VRAM_W, height: VRAM_H, depth_or_array_layers: 1 },
        );
        let (verts, params, draws) = flatten(&[], true);
        self.draw_frame(&verts, &params, &draws, true, true);
        self.initialized = true;
    }

    /// Advance the persistent display target by one frame without reading it back
    /// (used to accumulate drawn content across frames headlessly).
    pub fn accumulate(&mut self, ops: &[HwPrim]) {
        self.apply_ops(ops);
        let (verts, params, draws) = flatten(ops, true);
        let clear = !self.initialized;
        self.initialized = true;
        self.draw_frame(&verts, &params, &draws, false, clear);
    }

    fn draw_frame(&self, verts: &[u8], params: &[u8], draws: &[(u32, u32, bool, u32)], seed_blit: bool, clear: bool) {
        let vbuf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("verts"),
            size: verts.len() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&vbuf, 0, verts);
        let pbuf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("prim-params"),
            size: params.len() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&pbuf, 0, params);

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bg"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&self.vram_view) },
                wgpu::BindGroupEntry { binding: 1, resource: pbuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: self.config_buf.as_entire_binding() },
            ],
        });

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("psx-hw-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.target_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if clear { wgpu::LoadOp::Clear(wgpu::Color::BLACK) } else { wgpu::LoadOp::Load },
                        store: true,
                    },
                })],
                depth_stencil_attachment: None,
            });
            rp.set_bind_group(0, &bind_group, &[]);
            rp.set_vertex_buffer(0, vbuf.slice(..));
            // hybrid path seeds the target from the full persistent VRAM; the pure
            // path keeps the target persistent instead (drawn content stays).
            if seed_blit {
                rp.set_pipeline(&self.blit_pipeline);
                rp.draw(0..3, 0..1);
            }
            for &(start, count, semi, mode) in draws {
                if semi {
                    rp.set_pipeline(&self.pipelines[(mode + 1) as usize]);
                    let c = if mode == 0 { 0.5 } else if mode == 3 { 0.25 } else { 1.0 };
                    rp.set_blend_constant(wgpu::Color { r: c, g: c, b: c, a: c });
                } else {
                    rp.set_pipeline(&self.pipelines[0]);
                }
                rp.draw(start..(start + count), 0..1);
            }
        }
        self.queue.submit(std::iter::once(encoder.finish()));
    }

    /// Read the display window back from the persistent target, upscaled.
    pub fn read_display(&self, disp: [i32; 4]) -> (Vec<u8>, usize, usize) {
        let (tw, th) = (VRAM_W * self.scale, VRAM_H * self.scale);
        let bpr = tw * 4;
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        encoder.copy_texture_to_buffer(
            wgpu::ImageCopyTexture {
                texture: &self.target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::ImageCopyBuffer {
                buffer: &self.readback,
                layout: wgpu::ImageDataLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: Some(th) },
            },
            wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
        );
        self.queue.submit(std::iter::once(encoder.finish()));

        let slice = self.readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::Maintain::Wait);
        rx.recv().unwrap().unwrap();
        let mapped = slice.get_mapped_range();

        // Crop the display window, scaled up to internal resolution.
        let s = self.scale as usize;
        let stride = tw as usize; // target row width in pixels
        let (dx, dy, dw, dh) = (
            disp[0].max(0) as usize * s,
            disp[1].max(0) as usize * s,
            disp[2] as usize * s,
            disp[3] as usize * s,
        );
        let mut out = vec![0u8; dw * dh * 4];
        for y in 0..dh {
            let src = ((dy + y) * stride + dx) * 4;
            let dst = y * dw * 4;
            out[dst..dst + dw * 4].copy_from_slice(&mapped[src..src + dw * 4]);
        }
        drop(mapped);
        self.readback.unmap();
        (out, dw, dh)
    }
}

/// One-shot render (creates a fresh device) — for headless screenshots.
pub fn render_once(prims: &[HwPrim], disp: [i32; 4], vram: &[u16], scale: u32) -> (Vec<u8>, usize, usize) {
    HwRenderer::new(scale).render(prims, disp, vram)
}
