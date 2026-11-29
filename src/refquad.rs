//! Reference pictures on the card: each placed picture is a texture and a small uniform, drawn as a blended square (`shaders/refpic.wgsl`)
//! inside the view's own pass, the ones behind the model before it and the ones in front after it. It costs a handful of pixels' worth of
//! blending and one uniform write when something moved, and a picture's texture goes over once, with its mips, the first time it shows.
//! They are never drawn into the corner card or the saved thumbnail, and nothing picks them.

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use eframe::wgpu;

use crate::refpics::{Image, QuadDraw};

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq)]
struct Uniform {
    view_proj: [[f32; 4]; 4],
    middle: [f32; 4],
    across: [f32; 4],
    up: [f32; 4],
    alpha: [f32; 4],
}

struct Entry {
    /// Which pixels the texture holds (the address of the picture's [`Image`], which is replaced when the picture is read again).
    image: usize,
    _texture: wgpu::Texture,
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    written: Option<Uniform>,
}

pub struct RefQuads {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    entries: HashMap<u32, Entry>,
    /// What to draw this frame: behind the model, then in front of it (picture numbers).
    behind: Vec<u32>,
    front: Vec<u32>,
    /// Bytes sent to the card by the last [`RefQuads::set`], for the bench.
    pub last_upload: usize,
}

impl RefQuads {
    pub fn new(device: &wgpu::Device, samples: u32) -> RefQuads {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("reference picture"), source: wgpu::ShaderSource::Wgsl(include_str!("shaders/refpic.wgsl").into()) });
        let entry = |binding: u32, visibility: wgpu::ShaderStages, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("reference picture"),
            entries: &[
                entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }),
                entry(1, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }),
                entry(2, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("reference picture"), bind_group_layouts: &[Some(&layout)], ..Default::default() });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("reference picture"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_main"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: COLOR_FORMAT, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, cull_mode: None, ..Default::default() },
            // Tested against nothing and writing nothing: where it sits among the model is the order it is drawn in, not its depth.
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH_FORMAT, depth_write_enabled: Some(false), depth_compare: Some(wgpu::CompareFunction::Always), stencil: Default::default(), bias: Default::default() }),
            multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("reference picture"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });
        RefQuads { pipeline, layout, sampler, entries: HashMap::new(), behind: Vec::new(), front: Vec::new(), last_upload: 0 }
    }

    fn texture(device: &wgpu::Device, queue: &wgpu::Queue, image: &Image) -> wgpu::Texture {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("reference picture"),
            size: wgpu::Extent3d { width: image.w, height: image.h, depth_or_array_layers: 1 },
            mip_level_count: image.mips.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (k, mip) in image.mips.iter().enumerate() {
            let (w, h) = image.mip_size(k);
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: k as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                mip,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
        }
        texture
    }

    /// Gets this frame's pictures ready: textures for any that are new, the uniforms that changed. `placed` is every picture that is placed
    /// (shown now or not), so the texture of one that was taken off a plane or deleted is let go and one that has only faded out is kept.
    pub fn set(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, view_proj: glam::Mat4, draws: &[QuadDraw], placed: &[u32]) {
        self.last_upload = 0;
        self.entries.retain(|id, _| placed.contains(id));
        self.behind.clear();
        self.front.clear();
        for d in draws {
            let image = Arc::as_ptr(&d.image) as usize;
            if self.entries.get(&d.id).is_none_or(|e| e.image != image) {
                let began = std::time::Instant::now();
                let texture = Self::texture(device, queue, &d.image);
                let bytes = d.image.mips.iter().map(Vec::len).sum::<usize>();
                self.last_upload += bytes;
                log::info!("reference picture {} sent to the card: {} x {}, {} KB in {:.1} ms", d.id, d.image.w, d.image.h, bytes / 1024, began.elapsed().as_secs_f32() * 1000.0);
                let uniform = device.create_buffer(&wgpu::BufferDescriptor { label: Some("reference picture"), size: std::mem::size_of::<Uniform>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
                let view = texture.create_view(&Default::default());
                let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("reference picture"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    ],
                });
                self.entries.insert(d.id, Entry { image, _texture: texture, uniform, bind, written: None });
            }
            let e = self.entries.get_mut(&d.id).expect("made just above");
            let u = Uniform {
                view_proj: view_proj.to_cols_array_2d(),
                middle: d.middle.extend(0.0).to_array(),
                across: d.half_across.extend(0.0).to_array(),
                up: d.half_up.extend(0.0).to_array(),
                alpha: [d.alpha, 0.0, 0.0, 0.0],
            };
            if e.written != Some(u) {
                queue.write_buffer(&e.uniform, 0, bytemuck::bytes_of(&u));
                e.written = Some(u);
            }
            if d.in_front { self.front.push(d.id) } else { self.behind.push(d.id) }
        }
    }

    /// Draws the pictures behind the model (`front` false) or in front of it.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, front: bool) {
        let ids = if front { &self.front } else { &self.behind };
        if ids.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        for id in ids {
            if let Some(e) = self.entries.get(id) {
                pass.set_bind_group(0, &e.bind, &[]);
                pass.draw(0..4, 0..1);
            }
        }
    }
}
