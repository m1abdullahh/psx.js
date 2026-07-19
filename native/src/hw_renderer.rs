//! Hardware renderer (first backend): rasterize captured PSX primitives on the
//! GPU via wgpu (Metal on macOS / D3D12 on Windows), offscreen, and read the
//! result back. This is the seed of the full hardware renderer — it currently
//! handles flat/gouraud triangles and fills (the untextured demo path); textured
//! primitives, CLUT sampling, the PSX blend modes, and native-resolution VRAM
//! coherency are the next layers.
//!
//! It renders into a 1024x512 color target (VRAM space), one draw call per
//! primitive in submission order (painter's algorithm — the PSX has no
//! z-buffer), with a scissor rect per triangle for the draw-area clip. Runs
//! entirely headless (no window/surface), so it's validated by reading pixels
//! back and diffing against the software rasterizer.

use pixels::wgpu;
use psx::gpu::HwPrim;

const VRAM_W: u32 = 1024;
const VRAM_H: u32 = 512;

const SHADER: &str = r#"
struct VSOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec3<f32>,
};

@vertex
fn vs(@location(0) pos: vec2<f32>, @location(1) color: vec3<f32>) -> VSOut {
    var o: VSOut;
    // pos is in VRAM pixel coords (x: 0..1024, y: 0..512) -> NDC, y flipped.
    o.pos = vec4<f32>(pos.x / 512.0 - 1.0, 1.0 - pos.y / 256.0, 0.0, 1.0);
    o.color = color;
    return o;
}

@fragment
fn fs(in: VSOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color, 1.0);
}
"#;

/// Render the captured primitives and return the RGBA bytes of the display
/// window `[x, y, w, h]`, along with its width and height.
pub fn render(prims: &[HwPrim], disp: [i32; 4]) -> (Vec<u8>, usize, usize) {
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

    // Color target = full VRAM (1024x512).
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("vram-target"),
        size: wgpu::Extent3d { width: VRAM_W, height: VRAM_H, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("psx-hw-shader"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[],
        push_constant_ranges: &[],
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("psx-hw-pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: "vs",
            buffers: &[wgpu::VertexBufferLayout {
                array_stride: 5 * 4,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[
                    wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 },
                    wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 8, shader_location: 1 },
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
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview: None,
    });

    // Flatten primitives into a vertex buffer + a per-primitive draw list.
    let mut verts: Vec<f32> = Vec::new();
    let mut draws: Vec<(u32, u32, [u32; 4])> = Vec::new(); // (first_vertex, count, scissor x,y,w,h)
    let push = |verts: &mut Vec<f32>, x: f32, y: f32, r: f32, g: f32, b: f32| {
        verts.extend_from_slice(&[x, y, r, g, b]);
    };
    let full = [0u32, 0, VRAM_W, VRAM_H];
    for prim in prims {
        match *prim {
            HwPrim::Fill { x, y, w, h, r, g, b } => {
                let (fr, fg, fb) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
                let (x0, y0, x1, y1) = (x as f32, y as f32, (x + w) as f32, (y + h) as f32);
                let start = (verts.len() / 5) as u32;
                push(&mut verts, x0, y0, fr, fg, fb);
                push(&mut verts, x1, y0, fr, fg, fb);
                push(&mut verts, x0, y1, fr, fg, fb);
                push(&mut verts, x1, y0, fr, fg, fb);
                push(&mut verts, x1, y1, fr, fg, fb);
                push(&mut verts, x0, y1, fr, fg, fb);
                draws.push((start, 6, full));
            }
            HwPrim::Tri { v, clip } => {
                let start = (verts.len() / 5) as u32;
                for hv in &v {
                    push(&mut verts, hv.x as f32, hv.y as f32, hv.r as f32 / 255.0, hv.g as f32 / 255.0, hv.b as f32 / 255.0);
                }
                let sx = clip[0].clamp(0, VRAM_W as i32) as u32;
                let sy = clip[1].clamp(0, VRAM_H as i32) as u32;
                let sw = ((clip[2] - clip[0] + 1).max(0) as u32).min(VRAM_W - sx);
                let sh = ((clip[3] - clip[1] + 1).max(0) as u32).min(VRAM_H - sy);
                draws.push((start, 3, [sx, sy, sw, sh]));
            }
        }
    }

    let vbuf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("verts"),
        size: (verts.len() * 4).max(4) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let vbytes: Vec<u8> = verts.iter().flat_map(|f| f.to_le_bytes()).collect();
    queue.write_buffer(&vbuf, 0, &vbytes);

    // Readback buffer (bytes_per_row = 1024*4 = 4096, already 256-aligned).
    let bpr = VRAM_W * 4;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: (bpr * VRAM_H) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    {
        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("psx-hw-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: true,
                },
            })],
            depth_stencil_attachment: None,
        });
        rp.set_pipeline(&pipeline);
        rp.set_vertex_buffer(0, vbuf.slice(..));
        for (first, count, sc) in &draws {
            if sc[2] == 0 || sc[3] == 0 {
                continue;
            }
            rp.set_scissor_rect(sc[0], sc[1], sc[2], sc[3]);
            rp.draw(*first..(*first + *count), 0..1);
        }
    }
    encoder.copy_texture_to_buffer(
        wgpu::ImageCopyTexture {
            texture: &target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::ImageCopyBuffer {
            buffer: &readback,
            layout: wgpu::ImageDataLayout {
                offset: 0,
                bytes_per_row: Some(bpr),
                rows_per_image: Some(VRAM_H),
            },
        },
        wgpu::Extent3d { width: VRAM_W, height: VRAM_H, depth_or_array_layers: 1 },
    );
    queue.submit(std::iter::once(encoder.finish()));

    // Map and read the full VRAM target.
    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::Maintain::Wait);
    rx.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range();

    // Crop the display window.
    let (dx, dy, dw, dh) = (disp[0].max(0) as usize, disp[1].max(0) as usize, disp[2] as usize, disp[3] as usize);
    let mut out = vec![0u8; dw * dh * 4];
    for y in 0..dh {
        for x in 0..dw {
            let src = ((dy + y) * VRAM_W as usize + (dx + x)) * 4;
            let dst = (y * dw + x) * 4;
            out[dst..dst + 4].copy_from_slice(&mapped[src..src + 4]);
        }
    }
    drop(mapped);
    readback.unmap();
    (out, dw, dh)
}
