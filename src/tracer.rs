//! The card's side of the ray-traced picture: the scene's buffers, the path tracer's three compute passes (`shaders/trace.wgsl`), and the loop that
//! runs them. `run` is one worker thread's whole job: build the tree, send it over, trace a sample at a time (a few rows at a time, so each submission is
//! a few milliseconds and the window's own frames slip in between them), show the sums so far in a small picture the window can put on screen, and at the
//! end read the picture back, write it, and say so. Nothing in it touches the window's thread.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytemuck::{Pod, Zeroable};
use eframe::wgpu;
use eframe::wgpu::util::DeviceExt;
use glam::Vec3;

use crate::raytrace::{Part, Scene};

/// The camera as the tracer needs it: where it is, which way it faces, and how wide it sees.
#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub eye: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub fwd: Vec3,
    /// Perspective: tan(fov / 2) times the aspect, and tan(fov / 2). Orthographic: the half width and height of the view in the scene's units.
    pub half_w: f32,
    pub half_h: f32,
    pub ortho: bool,
}

impl Camera {
    pub fn of(cam: &crate::camera::OrbitCamera, aspect: f32) -> Camera {
        let (right, up, fwd) = (cam.rot * Vec3::X, cam.rot * Vec3::Y, cam.rot * Vec3::NEG_Z);
        let half_h = if cam.ortho { cam.distance * (cam.fov_y * 0.5).tan() } else { (cam.fov_y * 0.5).tan() };
        Camera { eye: cam.eye(), right, up, fwd, half_w: half_h * aspect, half_h, ortho: cam.ortho }
    }
}

/// What the clay is made of, from the look.
#[derive(Clone, Copy, Debug)]
pub struct Material {
    pub colour: [f32; 3],
    pub rough: f32,
    pub metal: f32,
    /// The share of bounces that go to the gloss.
    pub gloss: f32,
}

impl Material {
    /// The clay of a look: the matcaps are pictures of a lit ball, so what they stand for is a colour and a shine. (The zebra has no material; it is the studio's.)
    pub fn of(look: crate::view::Look) -> Material {
        use crate::view::Look;
        let (colour, rough, gloss) = match look {
            Look::Studio | Look::Zebra | Look::Painted => ([0.50, 0.40, 0.33], 0.55, 0.10),
            Look::Terracotta => ([0.56, 0.30, 0.20], 0.65, 0.08),
            Look::Chavant => ([0.36, 0.40, 0.34], 0.60, 0.08),
            Look::WarmClay => ([0.68, 0.56, 0.45], 0.70, 0.06),
            Look::Ceramic => ([0.80, 0.80, 0.82], 0.12, 0.35),
            Look::DarkWax => ([0.14, 0.11, 0.10], 0.35, 0.22),
        };
        Material { colour, rough, metal: 0.0, gloss }
    }
}

#[derive(Clone, Debug)]
pub struct Setup {
    pub size: [u32; 2],
    pub samples: u32,
    pub transparent: bool,
    /// Behind the model, as light.
    pub ground: [f32; 3],
    pub camera: Camera,
    pub material: Material,
    /// The way to the soft box and the sky's up, in the scene: both are fixed to the camera (the soft box up and to the left in front, as the studio look has its key).
    pub key: Vec3,
    pub up: Vec3,
}

impl Setup {
    /// The soft box's direction and the sky's up for a camera.
    pub fn lit_for(camera: &Camera) -> (Vec3, Vec3) {
        let view_key = Vec3::from_array(crate::studio::KEY_VIEW).normalize();
        (camera.right * view_key.x + camera.up * view_key.y - camera.fwd * view_key.z, camera.up)
    }
}

/// What the window can see of a trace under way, and what it can ask of it.
pub struct Shared {
    /// Samples a pixel done, and asked for.
    pub done: AtomicU32,
    pub total: u32,
    /// Finish after the sample being worked on, and save what there is.
    pub stop: AtomicBool,
    /// Throw it all away.
    pub cancel: AtomicBool,
    /// The small picture, once there is one: its size, and the texture the card writes it into.
    pub preview: Mutex<Option<(wgpu::Texture, [u32; 2])>>,
    pub phase: Mutex<String>,
    /// How the job ended: what to say, or what went wrong.
    pub result: Mutex<Option<Result<String, String>>>,
    pub started: Instant,
    /// How long it spent tracing (ms), for the numbers.
    pub trace_ms: AtomicU32,
}

impl Shared {
    pub fn new(total: u32) -> Shared {
        Shared { done: AtomicU32::new(0), total, stop: AtomicBool::new(false), cancel: AtomicBool::new(false), preview: Mutex::new(None), phase: Mutex::new(String::new()), result: Mutex::new(None), started: Instant::now(), trace_ms: AtomicU32::new(0) }
    }

    fn say(&self, text: &str) {
        *self.phase.lock().unwrap() = text.to_string();
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    eye: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    fwd: [f32; 4],
    size: [u32; 4],
    run: [u32; 4],
    clay: [f32; 4],
    mat: [f32; 4],
    ground: [f32; 4],
    key: [f32; 4],
    light: [f32; 4],
    sky_up: [f32; 4],
    prev: [u32; 4],
    /// x: the smooth angle in radians, 0 when off (`smooth.rs`).
    crease: [f32; 4],
}

use crate::studio::{KEY_COS, KEY_RADIANCE};
/// The most memory one band of sums takes (16 bytes a pixel): a picture bigger than this is traced a band of rows at a time.
const BAND_BYTES: u64 = 512 << 20;
/// How long one submission should take the card.
const SLICE_MS: f32 = 4.0;
/// The fewest rows a submission has.
const MIN_ROWS: u32 = 32;
/// The widest the preview is.
const PREVIEW_WIDTH: u32 = 960;

/// Runs a whole trace on this thread (see the module's note). `parts` are the visible objects as copied off the model.
pub fn run(device: wgpu::Device, queue: wgpu::Queue, parts: Vec<Part>, setup: Setup, shared: Arc<Shared>, ctx: egui::Context, path: PathBuf) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| trace(&device, &queue, parts, &setup, &shared, &ctx, &path)));
    let out = match result {
        Ok(r) => r,
        Err(_) => Err("The ray tracer stopped unexpectedly".to_string()),
    };
    if std::env::var_os("BARRO_BENCH").is_some() {
        println!("trace: {out:?}");
    }
    *shared.result.lock().unwrap() = Some(out);
    ctx.request_repaint();
}

fn trace(device: &wgpu::Device, queue: &wgpu::Queue, parts: Vec<Part>, setup: &Setup, shared: &Shared, ctx: &egui::Context, path: &std::path::Path) -> Result<String, String> {
    let [w, h] = setup.size;
    shared.say("Building the tree");
    let t = Instant::now();
    let scene = crate::raytrace::build(parts);
    let tree_ms = t.elapsed().as_secs_f32() * 1000.0;
    if scene.tris.is_empty() {
        return Err("There is nothing to draw: every object is hidden".to_string());
    }
    if shared.cancel.load(Ordering::Acquire) {
        return Err("Stopped".to_string());
    }
    shared.say("Sending the model to the card");
    let limits = device.limits();
    let biggest = (scene.nodes.len() * 32).max(scene.tris.len() * 16).max(scene.pos.len() * 12).max(scene.uv.len() * 8) as u64;
    if biggest > limits.max_storage_buffer_binding_size as u64 || biggest > limits.max_buffer_size {
        return Err(format!("This card can't hold the model for the ray tracer ({} MB in one buffer, it allows {} MB)", biggest >> 20, limits.max_storage_buffer_binding_size >> 20));
    }
    let storage = wgpu::BufferUsages::STORAGE;
    let init = |label: &str, bytes: &[u8]| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: if bytes.is_empty() { &[0u8; 32] } else { bytes }, usage: storage });
    let nodes = init("trace nodes", bytemuck::cast_slice(&scene.nodes));
    // Four words a triangle: its corners, and its layer of the maps (0 for none).
    let tris4: Vec<[u32; 4]> = scene.tris.iter().enumerate().map(|(k, t)| [t[0], t[1], t[2], scene.layer.get(k).copied().unwrap_or(0)]).collect();
    let tris = init("trace triangles", bytemuck::cast_slice(&tris4));
    drop(tris4);
    let uv = init("trace uvs", bytemuck::cast_slice(&scene.uv));
    let maps = skin_maps(device, queue, &scene.skins);
    let textured = !scene.skins.is_empty();
    let pos = init("trace points", bytemuck::cast_slice(&scene.pos));
    let nrm = init("trace normals", bytemuck::cast_slice(&scene.nrm));
    let paint = init("trace paint", bytemuck::cast_slice(&scene.paint));
    let painted = !scene.paint.is_empty();
    let radius = scene.radius();
    drop(scene);

    // The picture's rows in bands that fit the sums' buffer.
    let band_rows = ((BAND_BYTES.min(limits.max_storage_buffer_binding_size as u64).min(limits.max_buffer_size) / (w as u64 * 16)) as u32).clamp(1, h);
    let bands: Vec<(u32, u32)> = (0..h.div_ceil(band_rows)).map(|b| (b * band_rows, band_rows.min(h - b * band_rows))).collect();
    let accum = device.create_buffer(&wgpu::BufferDescriptor { label: Some("trace sums"), size: w as u64 * band_rows as u64 * 16, usage: storage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let pixels = device.create_buffer(&wgpu::BufferDescriptor { label: Some("trace pixels"), size: w as u64 * h as u64 * 4, usage: storage | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
    let params = device.create_buffer(&wgpu::BufferDescriptor { label: Some("trace params"), size: std::mem::size_of::<Params>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let preview_size = [w.min(PREVIEW_WIDTH), ((h as u64 * w.min(PREVIEW_WIDTH) as u64).div_ceil(w as u64) as u32).max(1)];
    let preview_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("trace preview"),
        size: wgpu::Extent3d { width: preview_size[0], height: preview_size[1], depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let preview_view = preview_tex.create_view(&Default::default());

    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("trace"), source: wgpu::ShaderSource::Wgsl(format!("{}{}", crate::studio::wgsl(), include_str!("shaders/trace.wgsl")).into()) });
    let entry = |binding: u32, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty, count: None };
    let buf = |read_only: bool| wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("trace layout"),
        entries: &[
            entry(0, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }),
            entry(1, buf(true)),
            entry(2, buf(true)),
            entry(3, buf(true)),
            entry(4, buf(true)),
            entry(5, buf(true)),
            entry(6, buf(false)),
            entry(7, buf(false)),
            entry(8, wgpu::BindingType::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format: wgpu::TextureFormat::Rgba8Unorm, view_dimension: wgpu::TextureViewDimension::D2 }),
            entry(9, buf(true)),
        ],
    });
    let map_entry = |binding: u32| entry(binding, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false });
    let maps_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("trace maps layout"),
        entries: &[map_entry(0), map_entry(1), map_entry(2), entry(3, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering))],
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor { label: Some("trace maps sampler"), address_mode_u: wgpu::AddressMode::Repeat, address_mode_v: wgpu::AddressMode::Repeat, mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
    let maps_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("trace maps"),
        layout: &maps_layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&maps[0]) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&maps[1]) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&maps[2]) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&sampler) },
        ],
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("trace bind"),
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: nodes.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: tris.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 3, resource: pos.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 4, resource: nrm.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 5, resource: paint.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 6, resource: accum.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 7, resource: pixels.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(&preview_view) },
            wgpu::BindGroupEntry { binding: 9, resource: uv.as_entire_binding() },
        ],
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("trace pipeline layout"), bind_group_layouts: &[Some(&layout), Some(&maps_layout)], immediate_size: 0 });
    let pipeline = |name: &str| device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some(name), layout: Some(&pl), module: &module, entry_point: Some(name), compilation_options: Default::default(), cache: None });
    let (p_trace, p_finish, p_preview) = (pipeline("trace"), pipeline("finish"), pipeline("preview"));

    let cam = &setup.camera;
    let flags = (painted as u32) | ((setup.transparent as u32) << 1) | ((textured as u32) << 2);
    let m = &setup.material;
    let base = Params {
        eye: [cam.eye.x, cam.eye.y, cam.eye.z, cam.ortho as u32 as f32],
        right: [cam.right.x, cam.right.y, cam.right.z, cam.half_w],
        up: [cam.up.x, cam.up.y, cam.up.z, cam.half_h],
        fwd: [cam.fwd.x, cam.fwd.y, cam.fwd.z, 0.0],
        size: [w, h, 0, 0],
        run: [0, 0, 0, flags],
        clay: [m.colour[0], m.colour[1], m.colour[2], m.rough],
        mat: [m.metal, m.gloss, radius, 1.0],
        ground: [setup.ground[0], setup.ground[1], setup.ground[2], 1.0],
        key: [setup.key.x, setup.key.y, setup.key.z, KEY_COS],
        light: [KEY_RADIANCE[0], KEY_RADIANCE[1], KEY_RADIANCE[2], 0.0],
        sky_up: [setup.up.x, setup.up.y, setup.up.z, 0.0],
        prev: [preview_size[0], preview_size[1], 0, 0],
        crease: [crate::smooth::shader_angle(), 0.0, 0.0, 0.0],
    };
    let dispatch = |pipeline: &wgpu::ComputePipeline, p: &Params, groups: [u32; 2]| -> wgpu::SubmissionIndex {
        queue.write_buffer(&params, 0, bytemuck::bytes_of(p));
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.set_bind_group(1, &maps_bind, &[]);
            pass.dispatch_workgroups(groups[0], groups[1], 1);
        }
        queue.submit([enc.finish()])
    };
    let wait = || {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    };

    *shared.preview.lock().unwrap() = Some((preview_tex.clone(), preview_size));
    shared.say("Tracing");
    let started = Instant::now();
    let mut rows_per = 16u32;
    let mut stopped_at: Option<u32> = None;
    let mut last_preview = Instant::now();
    let mut inflight: std::collections::VecDeque<wgpu::SubmissionIndex> = std::collections::VecDeque::new();
    let mut since = Instant::now();
    'bands: for &(y0, rows) in &bands {
        let mut enc = device.create_command_encoder(&Default::default());
        enc.clear_buffer(&accum, 0, None);
        queue.submit([enc.finish()]);
        for s in 0..setup.samples {
            let mut y = 0;
            while y < rows {
                if shared.cancel.load(Ordering::Acquire) {
                    return Err("Stopped".to_string());
                }
                let n = rows_per.min(rows - y);
                let p = Params { size: [w, h, y0, rows], run: [s, y, y + n, flags], ..base };
                // Two slices are in the queue at a time, so the card is never waiting for this thread to wake: on a card shared with other programs
                // every wait for a slice that is the only one in the queue costs a turn of the card's time-slicing (about 15 ms), and a pass of 70 slices crawled.
                inflight.push_back(dispatch(&p_trace, &p, [w.div_ceil(8), n.div_ceil(8)]));
                if inflight.len() > 2 {
                    let _ = device.poll(wgpu::PollType::Wait { submission_index: inflight.pop_front(), timeout: None });
                } else {
                    y += n;
                    continue;
                }
                let ms = since.elapsed().as_secs_f32() * 1000.0;
                since = Instant::now();
                if ms > 300.0 && std::env::var_os("BARRO_BENCH_TRACE").is_some() {
                    println!("trace: a slice of {n} rows took {ms:.0} ms at {:.2} s (sample {s}, row {y})", started.elapsed().as_secs_f32());
                }
                // About SLICE_MS a submission, whatever the card and the model.
                // (Never fewer than MIN_ROWS: a slice that came back slow because the machine was busy would shrink the next, and the waits between small slices
                // are slow on a busy machine, so a trace that starts at a bad moment would crawl for good.)
                rows_per = ((rows_per as f32 * (SLICE_MS / ms.max(0.05)).clamp(0.7, 1.5)).round() as u32).clamp(MIN_ROWS.min(rows), rows);
                y += n;
            }
            inflight.clear();
            wait();
            since = Instant::now();
            let done = s + 1;
            if std::env::var_os("BARRO_BENCH_TRACE").is_some() {
                println!("trace: sample {done} done at {:.2} s, {rows_per} rows a slice", started.elapsed().as_secs_f32());
            }
            if bands.len() == 1 {
                shared.done.store(done, Ordering::Release);
            }
            let stop = shared.stop.load(Ordering::Acquire);
            if done == setup.samples || stop || last_preview.elapsed() > Duration::from_millis(400) {
                // The sums so far as a small picture (always on the studio's ground: the window can't show nothing behind it).
                let p = Params { size: [w, h, y0, rows], run: [0, 0, 0, flags & !2], mat: [base.mat[0], base.mat[1], base.mat[2], done as f32], ..base };
                dispatch(&p_preview, &p, [preview_size[0].div_ceil(8), preview_size[1].div_ceil(8)]);
                last_preview = Instant::now();
                ctx.request_repaint();
            }
            if stop {
                stopped_at = Some(done);
                let p = Params { size: [w, h, y0, rows], run: [0, 0, 0, flags], mat: [base.mat[0], base.mat[1], base.mat[2], done as f32], ..base };
                dispatch(&p_finish, &p, [w.div_ceil(8), rows.div_ceil(8)]);
                wait();
                break 'bands;
            }
        }
        let p = Params { size: [w, h, y0, rows], run: [0, 0, 0, flags], mat: [base.mat[0], base.mat[1], base.mat[2], setup.samples as f32], ..base };
        dispatch(&p_finish, &p, [w.div_ceil(8), rows.div_ceil(8)]);
        wait();
        if bands.len() > 1 {
            shared.done.store(((y0 + rows) as u64 * setup.samples as u64 / h as u64) as u32, Ordering::Release);
        }
    }
    let trace_ms = started.elapsed().as_secs_f32() * 1000.0;
    shared.trace_ms.store(trace_ms as u32, Ordering::Release);

    shared.say("Reading the picture back");
    let read = device.create_buffer(&wgpu::BufferDescriptor { label: Some("trace read"), size: w as u64 * h as u64 * 4, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(&pixels, 0, &read, 0, w as u64 * h as u64 * 4);
    queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r.is_ok());
    });
    wait();
    if !rx.recv().unwrap_or(false) {
        return Err("The card wouldn't give the picture back".to_string());
    }
    let rgba: Vec<u8> = read.slice(..).get_mapped_range().map_err(|e| e.to_string())?.to_vec();
    read.unmap();
    shared.say("Writing the picture");
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    crate::picture::write_png(path, setup.size, &rgba).map_err(|e| format!("Couldn't save {name}: {e}"))?;
    Ok(format!(
        "Saved {name} ({w} x {h}, ray-traced, {} samples{}) in {:.1} s: the tree {tree_ms:.0} ms, {:.1} s on the card",
        stopped_at.unwrap_or(setup.samples),
        if stopped_at.is_some() { ", stopped early" } else { "" },
        shared.started.elapsed().as_secs_f32(),
        trace_ms / 1000.0
    ))
}

/// The biggest the maps the ray tracer holds may weigh, all layers of the three together.
const MAPS_BYTES: usize = 256 << 20;

/// The side the maps are held at: the biggest skin's, halved until every layer of all three maps fits `MAPS_BYTES` (and never under 256).
fn maps_side(skins: &[(Arc<crate::skin::Skin>, u32)]) -> u32 {
    let layers: usize = skins.iter().map(|(s, _)| s.layers as usize).sum();
    let mut side = skins.iter().map(|(s, _)| s.side).max().unwrap_or(1);
    while side > 256 && (side as usize).pow(2) * 4 * 3 * layers > MAPS_BYTES {
        side /= 2;
    }
    side
}

/// One layer of one map of a skin at `side` by `side`: the level of its pictures that is that size (or the nearest bigger one, sampled down), with no smaller ones kept.
fn layer_pixels(skin: &crate::skin::Skin, map: usize, layer: u32, side: u32) -> Vec<u8> {
    let level = (0..skin.levels).rev().find(|&l| crate::skin::level_side(skin.side, l) >= side).unwrap_or(0);
    let (range, from) = skin.at(level, layer);
    let src = &skin.maps[map][range];
    if from == side {
        return src.to_vec();
    }
    let mut out = vec![0u8; (side * side * 4) as usize];
    for y in 0..side {
        let sy = ((y as u64 * from as u64) / side as u64) as usize;
        for x in 0..side {
            let sx = ((x as u64 * from as u64) / side as u64) as usize;
            let (o, i) = (((y * side + x) * 4) as usize, (sy * from as usize + sx) * 4);
            out[o..o + 4].copy_from_slice(&src[i..i + 4]);
        }
    }
    out
}

/// The skins' maps as three texture arrays (a layer to a material, in the order `Scene::skins` gives), or one white, flat and plain pixel each when nothing is painted.
fn skin_maps(device: &wgpu::Device, queue: &wgpu::Queue, skins: &[(Arc<crate::skin::Skin>, u32)]) -> [wgpu::TextureView; 3] {
    let side = maps_side(skins);
    let layers: u32 = skins.iter().map(|(s, _)| s.layers).sum::<u32>().max(1);
    let formats = [wgpu::TextureFormat::Rgba8UnormSrgb, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureFormat::Rgba8Unorm];
    let plain: [[u8; 4]; 3] = [[255; 4], [255, 255, 0, 255], [128, 128, 255, 255]];
    std::array::from_fn(|map| {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(["trace colour", "trace orm", "trace normal"][map]),
            size: wgpu::Extent3d { width: side, height: side, depth_or_array_layers: layers },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: formats[map],
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let write = |layer: u32, pixels: &[u8]| {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d { x: 0, y: 0, z: layer }, aspect: wgpu::TextureAspect::All },
                pixels,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(side * 4), rows_per_image: Some(side) },
                wgpu::Extent3d { width: side, height: side, depth_or_array_layers: 1 },
            );
        };
        if skins.is_empty() {
            write(0, &plain[map]);
        }
        for (skin, first) in skins {
            for l in 0..skin.layers {
                write(first - 1 + l, &layer_pixels(skin, map, l, side));
            }
        }
        texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() })
    })
}
