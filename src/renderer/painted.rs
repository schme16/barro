//! A painted model on the card (see `skin.rs` for what it is made of, and `fs_paint` in `shaders/clay.wgsl` for how it is drawn).
//!
//! A skin goes over a slice a frame, like a new mesh does, so opening a painted model never costs the window a frame: its UVs and triangles, and then
//! its maps one row band at a time, a level after a level. The model is drawn as clay until the last band is there, and from then on in the painted look
//! (the view's **Painted** look) with the maps and the studio light.
//!
//! The points are the clay's own (the same buffer the brushes write to), so a stroke shows in the painted look as it does in any other; only the triangles
//! and the UVs are the skin's, and those don't change while you sculpt.

use std::ops::Range;
use std::sync::Arc;

use super::*;
use crate::skin::Skin;

/// How much of a skin goes over in a frame, and the longest the sending may take (the first big write after a quiet moment can cost more than its size says).
const SEND_BYTES: usize = 2 << 20;
const SEND_MS: f32 = 2.0;

/// What the window says about one object it draws: the skin it has, and which triangles it has hidden.
pub struct Painted {
    pub id: Option<u64>,
    pub skin: Arc<Skin>,
    pub hidden: Arc<Vec<u64>>,
}

pub struct State {
    pipeline: wgpu::RenderPipeline,
    buffers_layout: wgpu::BindGroupLayout,
    maps_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// A few words of nothing, in the place of a list that is empty (no hidden triangles, one material).
    empty: wgpu::Buffer,
    skins: Vec<Gpu>,
    /// Which skin each draw shows, by the draw's id (`None` is the one in hand).
    shows: Vec<(Option<u64>, u64)>,
    /// Bytes sent last frame, for the bench.
    pub last_send: usize,
}

struct Gpu {
    skin: Arc<Skin>,
    uv: wgpu::Buffer,
    tris: wgpu::Buffer,
    mat: Option<wgpu::Buffer>,
    maps: [wgpu::Texture; 3],
    maps_bind: wgpu::BindGroup,
    hidden: Option<(Arc<Vec<u64>>, wgpu::Buffer)>,
    buffers_bind: wgpu::BindGroup,
    /// How far the sending is: the item (the UVs, the triangles, the materials, then each layer of each level of each map) and the byte in it.
    item: usize,
    at: usize,
    /// Everything is there, or this one can't be shown (too big for the card's buffers) and is left as clay.
    done: bool,
    failed: bool,
}

impl Gpu {
    fn items(&self) -> usize {
        3 + 3 * self.skin.levels as usize * self.skin.layers as usize
    }
}

fn storage_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

impl State {
    pub fn new(device: &wgpu::Device, shader: &wgpu::ShaderModule, globals: &wgpu::BindGroupLayout, wire: &wgpu::BindGroupLayout) -> State {
        let buffers_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("painted buffers"), entries: &[storage_entry(0), storage_entry(1), storage_entry(2)] });
        let map = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false },
            count: None,
        };
        let maps_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("painted maps"),
            entries: &[map(0), map(1), map(2), wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("painted layout"), bind_group_layouts: &[Some(globals), Some(wire), Some(&buffers_layout), Some(&maps_layout)], ..Default::default() });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("painted"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module: shader, entry_point: Some("vs_paint"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_paint"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: COLOR_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH_FORMAT, depth_write_enabled: Some(true), depth_compare: Some(wgpu::CompareFunction::Less), stencil: Default::default(), bias: Default::default() }),
            multisample: wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
            multiview_mask: None,
            cache: None,
        });
        // Trilinear and anisotropic: the maps are drawn at a slant as often as not, and a mip chain alone would blur them there.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("painted sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });
        let empty = device.create_buffer(&wgpu::BufferDescriptor { label: Some("painted empty"), size: 16, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: false });
        State { pipeline, buffers_layout, maps_layout, sampler, empty, skins: Vec::new(), shows: Vec::new(), last_send: 0 }
    }

    fn buffer(device: &wgpu::Device, label: &str, bytes: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: bytes.max(16).next_multiple_of(4) as u64, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
    }

    fn make(&self, device: &wgpu::Device, skin: &Arc<Skin>) -> Gpu {
        let limit = device.limits().max_storage_buffer_binding_size as usize;
        let uv = Self::buffer(device, "painted uv", skin.uv.len() * 8);
        let tris = Self::buffer(device, "painted triangles", skin.tris.len() * 12);
        let mat = (!skin.mat.is_empty()).then(|| Self::buffer(device, "painted materials", skin.mat.len().next_multiple_of(4)));
        let formats = [wgpu::TextureFormat::Rgba8UnormSrgb, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureFormat::Rgba8Unorm];
        let maps: [wgpu::Texture; 3] = std::array::from_fn(|k| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(["painted colour", "painted orm", "painted normal"][k]),
                size: wgpu::Extent3d { width: skin.side, height: skin.side, depth_or_array_layers: skin.layers },
                mip_level_count: skin.levels,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: formats[k],
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        });
        let views: Vec<wgpu::TextureView> = maps.iter().map(|t| t.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() })).collect();
        let maps_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("painted maps"),
            layout: &self.maps_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&views[0]) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&views[1]) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&views[2]) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        let mut g = Gpu { skin: skin.clone(), uv, tris, mat, maps, maps_bind, hidden: None, buffers_bind: self.buffers_bind(device, None, None, None), item: 0, at: 0, done: false, failed: skin.uv.len() * 8 > limit || skin.tris.len() * 12 > limit };
        g.buffers_bind = self.buffers_bind(device, Some(&g.uv), g.mat.as_ref(), None);
        g
    }

    /// The group the vertex stage reads the UVs, materials and hidden bits through.
    fn buffers_bind(&self, device: &wgpu::Device, uv: Option<&wgpu::Buffer>, mat: Option<&wgpu::Buffer>, hidden: Option<&wgpu::Buffer>) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("painted buffers"),
            layout: &self.buffers_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uv.unwrap_or(&self.empty).as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: mat.unwrap_or(&self.empty).as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: hidden.unwrap_or(&self.empty).as_entire_binding() },
            ],
        })
    }

    /// Sends up to `budget` bytes of skin `g` (and no more than `ms` of the window's time). Returns how many went.
    fn send(g: &mut Gpu, queue: &wgpu::Queue, budget: usize, started: &std::time::Instant) -> usize {
        let mut sent = 0;
        while !g.done && !g.failed && sent < budget && started.elapsed().as_secs_f32() * 1000.0 < SEND_MS {
            let left = budget - sent;
            let skin = g.skin.clone();
            let n = match g.item {
                0 | 1 | 2 => {
                    let (bytes, buffer): (&[u8], Option<wgpu::Buffer>) = match g.item {
                        0 => (bytemuck::cast_slice(&skin.uv), Some(g.uv.clone())),
                        1 => (bytemuck::cast_slice(&skin.tris), Some(g.tris.clone())),
                        _ => (&skin.mat[..], g.mat.clone()),
                    };
                    match buffer {
                        Some(b) if !bytes.is_empty() => {
                            // Written in multiples of four, so a materials list that doesn't end on one is padded with nothing (the buffer is that long and zero).
                            let to = (g.at + left).min(bytes.len());
                            let to = if to < bytes.len() { to / 4 * 4 } else { to };
                            if to > g.at {
                                if to == bytes.len() && bytes.len() % 4 != 0 {
                                    let mut tail = bytes[g.at..].to_vec();
                                    tail.resize(tail.len().next_multiple_of(4), 0);
                                    queue.write_buffer(&b, g.at as u64, &tail);
                                } else {
                                    queue.write_buffer(&b, g.at as u64, &bytes[g.at..to]);
                                }
                            }
                            let n = to - g.at;
                            g.at = to;
                            if g.at >= bytes.len() {
                                g.item += 1;
                                g.at = 0;
                            }
                            n.max(1)
                        }
                        _ => {
                            g.item += 1;
                            g.at = 0;
                            1
                        }
                    }
                }
                k => {
                    // A layer of a level of a map: rows of it, as many as the budget holds.
                    let k = k - 3;
                    let per_map = (skin.levels * skin.layers) as usize;
                    let (map, rest) = (k / per_map, k % per_map);
                    let (level, layer) = ((rest / skin.layers as usize) as u32, (rest % skin.layers as usize) as u32);
                    let (range, side) = skin.at(level, layer);
                    let row = side as usize * 4;
                    let rows_done = g.at / row;
                    let rows = (left / row).max(1).min(side as usize - rows_done);
                    let from = range.start + rows_done * row;
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo { texture: &g.maps[map], mip_level: level, origin: wgpu::Origin3d { x: 0, y: rows_done as u32, z: layer }, aspect: wgpu::TextureAspect::All },
                        &skin.maps[map][from..from + rows * row],
                        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row as u32), rows_per_image: Some(rows as u32) },
                        wgpu::Extent3d { width: side, height: rows as u32, depth_or_array_layers: 1 },
                    );
                    g.at += rows * row;
                    if g.at >= row * side as usize {
                        g.item += 1;
                        g.at = 0;
                    }
                    rows * row
                }
            };
            sent += n;
            if g.item >= g.items() {
                g.done = true;
            }
        }
        sent
    }
}

impl Renderer {
    /// Every frame, with what the window knows of its objects' skins: makes the card's copy of a new one, lets go of those no object has any more, notes
    /// which hidden triangles each draws without, and sends a slice of what isn't over yet. Returns whether what is drawn changes (a skin whole, one
    /// gone, a triangle hidden or shown), so the view is drawn again; a slice sent changes nothing, as the model is clay until it is whole.
    pub fn painted_sync(&mut self, rs: &RenderState, list: &[Painted]) -> bool {
        let p = &mut self.painted;
        let before = p.skins.len();
        let whole = p.skins.iter().filter(|g| g.done).count();
        p.skins.retain(|g| list.iter().any(|l| l.skin.id == g.skin.id));
        let mut changed = p.skins.len() != before;
        p.shows.clear();
        for l in list {
            if !p.skins.iter().any(|g| g.skin.id == l.skin.id) {
                let g = p.make(&rs.device, &l.skin);
                p.skins.push(g);
                changed = true;
            }
            p.shows.push((l.id, l.skin.id));
            let at = p.skins.iter().position(|g| g.skin.id == l.skin.id).unwrap();
            let same = p.skins[at].hidden.as_ref().map_or(l.hidden.is_empty(), |(bits, _)| Arc::ptr_eq(bits, &l.hidden));
            if !same {
                changed = true;
                // The bits are sent whole (a bit a triangle: 325 KB for 2.6 million), as pairs of 32 bits.
                let buffer = (!l.hidden.is_empty()).then(|| {
                    let b = State::buffer(&rs.device, "painted hidden", l.hidden.len() * 8);
                    rs.queue.write_buffer(&b, 0, bytemuck::cast_slice(&l.hidden));
                    b
                });
                let g = &p.skins[at];
                let bind = p.buffers_bind(&rs.device, Some(&g.uv), g.mat.as_ref(), buffer.as_ref());
                let g = &mut p.skins[at];
                g.buffers_bind = bind;
                g.hidden = buffer.map(|b| (l.hidden.clone(), b));
            }
        }
        let started = std::time::Instant::now();
        let mut sent = 0;
        for g in &mut p.skins {
            if !g.done && !g.failed {
                sent += State::send(g, &rs.queue, SEND_BYTES.saturating_sub(sent), &started);
            }
        }
        p.last_send = sent;
        changed || p.skins.iter().filter(|g| g.done).count() != whole
    }

    /// Whether every skin the card has been given is over (or can't be), so a picture of the view shows it as painted.
    pub fn painted_ready(&self) -> bool {
        self.painted.skins.iter().all(|g| g.done || g.failed)
    }

    /// How many corners the painted look draws for this object, if the card has its skin whole (otherwise it is drawn as clay).
    pub(super) fn painted_corners(&self, id: Option<u64>) -> Option<u32> {
        let (_, skin) = self.painted.shows.iter().find(|(i, _)| *i == id)?;
        let g = self.painted.skins.iter().find(|g| g.skin.id == *skin && g.done)?;
        Some(g.skin.tris.len() as u32 * 3)
    }

    /// Draws this object in the painted look, corners `range` of it (all of them with `None`), if it has a skin the card has whole. Returns whether it did.
    /// The globals' group is set by the caller.
    pub(super) fn painted_draw(&self, pass: &mut wgpu::RenderPass, device: &wgpu::Device, id: Option<u64>, range: Option<Range<u32>>) -> bool {
        let Some(total) = self.painted_corners(id) else { return false };
        let (_, skin) = self.painted.shows.iter().find(|(i, _)| *i == id).unwrap();
        let g = self.painted.skins.iter().find(|g| g.skin.id == *skin).unwrap();
        let Some(vbuf) = self.buffers(id).and_then(|b| b.vbuf.as_ref()) else { return false };
        let mesh = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("painted mesh"),
            layout: &self.wire_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: vbuf.as_entire_binding() }, wgpu::BindGroupEntry { binding: 1, resource: g.tris.as_entire_binding() }],
        });
        pass.set_pipeline(&self.painted.pipeline);
        pass.set_bind_group(1, &mesh, &[]);
        pass.set_bind_group(2, &g.buffers_bind, &[]);
        pass.set_bind_group(3, &g.maps_bind, &[]);
        pass.draw(range.unwrap_or(0..total), 0..1);
        true
    }
}
