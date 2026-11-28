//! The 3D view: the mesh drawn offscreen with 4x MSAA into a texture egui shows.
//!
//! The vertex buffer mirrors the mesh's pages. After a stroke only the changed pages are
//! written, merged into runs, so a dab on a million-vertex model sends a few hundred kilobytes,
//! not tens of megabytes. Triangles don't change while sculpting, so the index buffer is written
//! once per model.

use bytemuck::{Pod, Zeroable};
use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use glam::Mat4;

use crate::mesh::{PAGE, SculptMesh};

const SAMPLES: u32 = 4;
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// 20 bytes: position, and the normal as four snorm16 (the fourth is the mask, 0 to 1).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuVertex {
    pos: [f32; 3],
    nrm: [i16; 4],
}

fn gpu_vertex(p: glam::Vec3, n: glam::Vec3, mask: f32) -> GpuVertex {
    let q = |x: f32| (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
    GpuVertex { pos: p.to_array(), nrm: [q(n.x), q(n.y), q(n.z), q(mask)] }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Globals {
    pub view_proj: [[f32; 4]; 4],
    pub view: [[f32; 4]; 4],
    pub clay: [f32; 4],
    pub look: [f32; 4],
}

impl Globals {
    /// Which look the mask has (0 graphite, 1 slate, 2 frost).
    pub fn with_mask_look(mut self, style: u32) -> Globals {
        self.look[2] = style as f32;
        self
    }

    pub fn new(view_proj: Mat4, view: Mat4, clay: [f32; 3], cavity: f32) -> Globals {
        Globals { view_proj: view_proj.to_cols_array_2d(), view: view.to_cols_array_2d(), clay: [clay[0], clay[1], clay[2], 1.0], look: [cavity, 0.6, 0.0, 0.0] }
    }
}

struct Targets {
    size: [u32; 2],
    msaa: wgpu::TextureView,
    resolve: wgpu::TextureView,
    depth: wgpu::TextureView,
    egui_id: egui::TextureId,
}

pub struct Renderer {
    pipeline: wgpu::RenderPipeline,
    globals: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    vbuf: Option<wgpu::Buffer>,
    ibuf: Option<wgpu::Buffer>,
    index_count: u32,
    targets: Option<Targets>,
    scratch: Vec<GpuVertex>,
    /// Bytes of vertices sent last time `upload_pages` ran.
    pub last_upload: usize,
}

impl Renderer {
    pub fn new(device: &wgpu::Device) -> Renderer {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("clay"), source: wgpu::ShaderSource::Wgsl(include_str!("shaders/clay.wgsl").into()) });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("clay layout"), bind_group_layouts: &[Some(&layout)], ..Default::default() });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("clay"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<GpuVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm16x4],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: COLOR_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
            multiview_mask: None,
            cache: None,
        });
        Renderer { pipeline, globals, bind_group, vbuf: None, ibuf: None, index_count: 0, targets: None, scratch: Vec::new(), last_upload: 0 }
    }

    /// A new model: fresh buffers for all of it.
    pub fn set_mesh(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mesh: &SculptMesh) {
        let make = |label: &str, size: u64, usage: wgpu::BufferUsages| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let vbuf = make("vertices", (mesh.pos.len() * std::mem::size_of::<GpuVertex>()) as u64, wgpu::BufferUsages::VERTEX);
        let ibuf = make("indices", (mesh.tris.len() * 12) as u64, wgpu::BufferUsages::INDEX);
        queue.write_buffer(&ibuf, 0, bytemuck::cast_slice(&mesh.tris));
        self.vbuf = Some(vbuf);
        self.ibuf = Some(ibuf);
        self.index_count = mesh.tris.len() as u32 * 3;
        let all: Vec<usize> = (0..mesh.pages.len()).collect();
        self.upload_pages(queue, mesh, &all);
    }

    /// Sends these pages (sorted) of the mesh, joined into runs of neighbouring pages.
    pub fn upload_pages(&mut self, queue: &wgpu::Queue, mesh: &SculptMesh, pages: &[usize]) {
        let Some(vbuf) = &self.vbuf else { return };
        self.last_upload = 0;
        let mut i = 0;
        while i < pages.len() {
            let mut j = i + 1;
            while j < pages.len() && pages[j] == pages[j - 1] + 1 {
                j += 1;
            }
            let start = pages[i] * PAGE;
            let end = ((pages[j - 1] + 1) * PAGE).min(mesh.pos.len());
            self.scratch.clear();
            self.scratch.extend((start..end).map(|v| gpu_vertex(mesh.pos[v], mesh.nrm[v], mesh.mask.get(v))));
            let bytes: &[u8] = bytemuck::cast_slice(&self.scratch);
            queue.write_buffer(vbuf, (start * std::mem::size_of::<GpuVertex>()) as u64, bytes);
            self.last_upload += bytes.len();
            i = j;
        }
    }

    fn ensure_targets(&mut self, rs: &RenderState, size: [u32; 2]) {
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        let device = &rs.device;
        let make = |label: &str, format, samples, usage, view_formats: &[wgpu::TextureFormat]| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats,
            })
        };
        let msaa = make("view msaa", COLOR_FORMAT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT, &[]).create_view(&Default::default());
        // egui shows native textures with no colour conversion, so it gets a plain UNORM view of
        // the same bytes we render through an sRGB view.
        let resolve_tex = make("view resolve", wgpu::TextureFormat::Rgba8Unorm, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING, &[COLOR_FORMAT]);
        let resolve = resolve_tex.create_view(&wgpu::TextureViewDescriptor { format: Some(COLOR_FORMAT), ..Default::default() });
        let display = resolve_tex.create_view(&Default::default());
        let depth = make("view depth", DEPTH_FORMAT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT, &[]).create_view(&Default::default());
        let mut renderer = rs.renderer.write();
        let egui_id = match &self.targets {
            Some(old) => {
                renderer.update_egui_texture_from_wgpu_texture(device, &display, wgpu::FilterMode::Nearest, old.egui_id);
                old.egui_id
            }
            None => renderer.register_native_texture(device, &display, wgpu::FilterMode::Nearest),
        };
        self.targets = Some(Targets { size, msaa, resolve, depth, egui_id });
    }

    /// The texture the view was last drawn into.
    pub fn texture_id(&self) -> Option<egui::TextureId> {
        self.targets.as_ref().map(|t| t.egui_id)
    }

    /// Draws the view at `size` pixels and returns the texture egui shows it with.
    pub fn render(&mut self, rs: &RenderState, size: [u32; 2], globals: &Globals, background: [f64; 3]) -> egui::TextureId {
        let size = [size[0].max(1), size[1].max(1)];
        self.ensure_targets(rs, size);
        let t = self.targets.as_ref().unwrap();
        rs.queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(globals));
        let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("view") });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clay"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.msaa,
                    depth_slice: None,
                    resolve_target: Some(&t.resolve),
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: background[0], g: background[1], b: background[2], a: 1.0 }), store: wgpu::StoreOp::Discard },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            if let (Some(v), Some(i)) = (&self.vbuf, &self.ibuf) {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_vertex_buffer(0, v.slice(..));
                pass.set_index_buffer(i.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..self.index_count, 0, 0..1);
            }
        }
        rs.queue.submit([enc.finish()]);
        t.egui_id
    }
}
