//! Brushes on the card, for models too dense for the processor to keep up with (20 million triangles and up).
//!
//! On the processor a dab looks at the pages it reaches, works out what each point wants, and moves them; the points and their normals are
//! then sent to the card. Here the points never leave it. The card holds the model's triangles and neighbours (`Resident`, sent over a slice
//! a frame once a model is big enough), the brush's passes (`brush.wgsl`) work the pages a dab reaches a workgroup each, and the window
//! reads the changed pages back a few frames later without waiting for them, to keep its own copy (picking, undo, saving and the other
//! tools all work from that) in step. Frames never stall on the card: a page read comes back when the card is done with it.
//!
//! What the window's copy can lag by is a few frames of dabs. The brush's reach is found on the card (from bounds it keeps up itself), so
//! it is right however far behind the copy is; picking a dab's place uses the copy, which is off by what a few dabs moved the clay.
//!
//! A stroke that can't run here (dynamic topology, auto-masks, sculpt layers, a brush that isn't in the list) runs on the processor as
//! before, and so does any stroke on a model under the triangle count that is set (`threshold`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use eframe::wgpu;
use glam::{Mat3A, Vec3};

use crate::brush::{Before, Dab, Tool};
use crate::mesh::{SculptMesh, PAGE};
use crate::shape::{Falloff, Stamp, TIP_REACH};

/// The most copies of a dab (symmetry) one dab runs with.
pub const MAXC: usize = 16;
const LISTCAP: usize = 2048;
const RINGCAP: usize = 262144;
/// The most pages one read brings back.
const TAKEMAX: usize = 256;
/// The most a frame spends landing reads (see `land_ms`).
const LAND_MS: f32 = 3.0;
/// The pages of a read that go in at once (a quarter of the most one holds).
const LAND_PAGES: usize = 64;
const PAGE_WORDS: usize = PAGE * 5;
/// Where things are in `ctl`, in words (the same numbers are at the top of `brush.wgsl`).
const C_LIST: usize = 0;
const C_RING: usize = 2056;
const C_ARGS: usize = 264208;
const C_SURF: usize = 264224;
const C_PART: usize = 264352;
const C_EXT: usize = 526496;
const C_DIRTY: usize = 526504;
/// The room each dab's numbers take, and how many dabs go to the card at once.
const SLOT: usize = 2048;
const SLOTS: usize = 64;
/// What a read brings back, in words: the count, the pages' numbers, then the pages.
const OUT_WORDS: usize = 2 + TAKEMAX + TAKEMAX * PAGE_WORDS;
const STAGINGS: usize = 3;
/// Bytes of a model's rows sent to the card in a frame while it gets ready.
const PREP_BYTES: usize = 8 << 20;

/// How many triangles a model has to have before its brushes run on the card (`BARRO_GPU_BRUSH=off`, `on` or a number overrides it).
pub const DEFAULT_THRESHOLD: usize = 16_000_000;
static THRESHOLD: AtomicUsize = AtomicUsize::new(DEFAULT_THRESHOLD);

pub fn threshold() -> usize {
    THRESHOLD.load(Ordering::Relaxed)
}

pub fn set_threshold(tris: usize) {
    THRESHOLD.store(tris, Ordering::Relaxed);
}

fn file() -> Option<std::path::PathBuf> {
    Some(crate::update::config_dir()?.join("gpubrush.json"))
}

/// Reads the count kept last time, then the environment (which wins, for the bench and the captures).
pub fn load() {
    if let Some(n) = file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| t.trim().parse::<usize>().ok()) {
        set_threshold(n);
    }
    if let Ok(v) = std::env::var("BARRO_GPU_BRUSH") {
        match v.as_str() {
            "off" | "0" => set_threshold(usize::MAX),
            "on" => set_threshold(0),
            n => {
                if let Ok(n) = n.parse() {
                    set_threshold(n);
                }
            }
        }
    }
}

pub fn save() {
    if let Some(f) = file() {
        let _ = std::fs::write(f, threshold().to_string());
    }
}

/// What a device has to be asked for, so the brushes' passes can bind all their buffers (the default is eight).
pub fn want_limits(adapter: &wgpu::Limits, wanted: &mut wgpu::Limits) {
    wanted.max_storage_buffers_per_shader_stage = adapter.max_storage_buffers_per_shader_stage.min(16);
}

/// The brushes that have a pass on the card.
pub fn supports(tool: Tool) -> bool {
    code(tool).is_some()
}

fn code(tool: Tool) -> Option<u32> {
    Some(match tool {
        Tool::Draw => 0,
        Tool::Clay => 1,
        Tool::Inflate => 2,
        Tool::Smooth => 3,
        Tool::Flatten => 4,
        Tool::Mask => 5,
        Tool::Grab => 6,
        _ => return None,
    })
}

/// Whether this brush measures every point against where the stroke found it (Clay's height cap does).
/// Whether a stroke of this brush on the card works from a copy of the points as it began (Clay's kind, and Grab).
pub fn needs_start(tool: Tool) -> bool {
    indexed(tool) || tool == Tool::Grab
}

/// Whether a stroke of this brush with this many symmetry copies keeps what each copy has laid on the card (`Stroke::card_caps`), in the start buffer: the
/// brushes the card has that add as they go, with two to four copies (four sums a point).
pub fn keeps_sums(tool: Tool, copies: usize) -> bool {
    (2..=4).contains(&copies) && matches!(tool, Tool::Draw | Tool::Inflate | Tool::Smooth | Tool::Mask)
}

pub fn indexed(tool: Tool) -> bool {
    tool == Tool::Clay
}

/// One copy of a dab (the dab itself, then each symmetry copy): where it lands, how it turns what it carries, and which way a tip points.
#[derive(Clone, Debug)]
pub struct CopyJob {
    /// Which of the stroke's copies this one lays for, a bit each (its own, and any that landed on its place): see `Stroke::cap_copies`.
    pub slots: u32,
    pub centre: Vec3,
    pub turn: Mat3A,
    pub way: Vec3,
    pub lean: Option<Vec3>,
}

/// One dab, as the stroke reads it for the card (`Stroke::gpu_dab`).
#[derive(Clone, Debug)]
pub struct DabJob {
    pub tool: Tool,
    pub dab: Dab,
    pub copies: Vec<CopyJob>,
    pub stamped: bool,
    /// How many dabs this one stands for (see `Stroke::merged`).
    pub merged: f32,
    /// The stroke keeps what each copy has laid (see `Stroke::card_caps`), in the start buffer.
    pub cap: bool,
    /// Inflate's mirror planes (normal, distance), to hold points off them (see `Stroke::mirror_planes`).
    pub planes: Vec<[f32; 4]>,
}

pub enum Job {
    Dab(DabJob),
    /// Grab takes hold: the pages it holds, and where each copy of it began.
    Grab { copies: Vec<CopyJob>, radius: f32, pages: Vec<u32> },
    /// Grab moves what it holds to this far from where it began.
    Drag(Vec3),
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CopyU {
    c: [f32; 4],
    m0: [f32; 4],
    m1: [f32; 4],
    m2: [f32; 4],
    way: [f32; 4],
    lean: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DabU {
    h0: [u32; 4],
    h1: [u32; 4],
    h2: [f32; 4],
    h3: [f32; 4],
    h4: [f32; 4],
    copies: [CopyU; MAXC],
    planes: [[f32; 4]; 4],
}

/// What the card holds of one model, and how far it has got.
struct Resident {
    /// What it was made for: a model that changes under it (a new buffer, other triangles) is the end of it.
    key: Key,
    verts: wgpu::Buffer,
    tris: wgpu::Buffer,
    adj: wgpu::Buffer,
    vt: wgpu::Buffer,
    vn: wgpu::Buffer,
    ctl: wgpu::Buffer,
    bounds: wgpu::Buffer,
    scratch: wgpu::Buffer,
    tables: wgpu::Buffer,
    out: wgpu::Buffer,
    /// Clay's and Grab's copy of the points as the stroke began: made when a stroke asks for it, let go of when the window says (see `let_go_of_start`).
    start: Option<wgpu::Buffer>,
    dummy: wgpu::Buffer,
    bind: wgpu::BindGroup,
    n_verts: usize,
    n_pages: usize,
    stage: u8,
    at: usize,
}

#[derive(Clone, PartialEq)]
struct Key {
    verts: wgpu::Buffer,
    tris: usize,
    adj: usize,
    n_verts: usize,
    n_tris: usize,
}

struct Staging {
    buf: wgpu::Buffer,
    ready: Arc<AtomicBool>,
    busy: bool,
    epoch: u64,
    /// How many of the read's pages are in the window's copy already.
    done: usize,
}

/// What a stroke that is waiting for the last one gives the card once it goes (see `GpuBrush::next`).
struct Next {
    tool: Tool,
    tables: Vec<f32>,
}

struct Pipes {
    group0: wgpu::BindGroupLayout,
    group1: wgpu::BindGroupLayout,
    p: std::collections::HashMap<&'static str, wgpu::ComputePipeline>,
}

/// The brushes' side of the window: the passes, what is on the card, what is waiting to go, and what is on its way back.
pub struct GpuBrush {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipes: Pipes,
    uniform: wgpu::Buffer,
    uniform_bind: wgpu::BindGroup,
    res: Option<Resident>,
    jobs: Vec<Job>,
    staging: Vec<Staging>,
    inflight: VecDeque<usize>,
    /// How many jobs have gone to the card, and the most of them a read that left nothing behind has seen.
    epoch: u64,
    clean_epoch: u64,
    stamp: u32,
    stroke: u32,
    tool: Option<Tool>,
    /// Grab: where each copy began and how big it is, for each drag.
    grab: Option<(Vec<CopyJob>, f32)>,
    /// A stroke begun while the last was still owed pages: it waits here, its dabs held in `jobs` after the last stroke's first `held`, until
    /// those pages are in (a frame or a few), so each read lands in the before picture of the stroke that made it and the press doesn't wait.
    next: Option<Next>,
    held: usize,
    /// Wait for the card after each frame's passes and time them (the bench turns this on).
    pub time: bool,
    /// How long a frame may spend putting reads into the window's copy before it leaves the rest for the next (the one it began, at least).
    land_ms: f32,
    /// What the passes of the last frame took the card (when `time` is on), and what they cost the window to hand over.
    pub last_ms: f32,
    pub last_submit_ms: f32,
    pub last_read: usize,
}

impl GpuBrush {
    /// None when the device can't bind enough buffers to a pass (see `want_limits`).
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Option<GpuBrush> {
        if device.limits().max_storage_buffers_per_shader_stage < 11 {
            return None;
        }
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("brush"), source: wgpu::ShaderSource::Wgsl(include_str!("shaders/brush.wgsl").into()) });
        let storage = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None }, count: None };
        let ro = [3, 4, 5, 6, 9];
        let entries: Vec<_> = (0..11).map(|b| storage(b, ro.contains(&b))).collect();
        let group0 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("brush buffers"), entries: &entries });
        let group1 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("brush dab"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: std::num::NonZeroU64::new(std::mem::size_of::<DabU>() as u64) },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("brush layout"), bind_group_layouts: &[Some(&group0), Some(&group1)], immediate_size: 0 });
        let names = ["begin", "begin_ring", "pick_pages", "prep", "surf_a", "surf_b", "apply1", "apply2", "finish", "grab_apply", "extract_args", "extract"];
        let p = names.iter().map(|&n| (n, device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some(n), layout: Some(&layout), module: &module, entry_point: Some(n), compilation_options: Default::default(), cache: None }))).collect();
        let uniform = device.create_buffer(&wgpu::BufferDescriptor { label: Some("brush dabs"), size: (SLOT * SLOTS) as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let uniform_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("brush dab"),
            layout: &group1,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &uniform, offset: 0, size: std::num::NonZeroU64::new(SLOT as u64) }) }],
        });
        let staging = (0..STAGINGS)
            .map(|_| Staging { buf: device.create_buffer(&wgpu::BufferDescriptor { label: Some("brush read"), size: (OUT_WORDS * 4) as u64, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }), ready: Arc::new(AtomicBool::new(false)), busy: false, epoch: 0, done: 0 })
            .collect();
        Some(GpuBrush { device, queue, pipes: Pipes { group0, group1, p }, uniform, uniform_bind, res: None, jobs: Vec::new(), staging, inflight: VecDeque::new(), epoch: 0, clean_epoch: 0, stamp: 0, stroke: 0, tool: None, grab: None, next: None, held: 0, time: false, land_ms: LAND_MS, last_ms: 0.0, last_submit_ms: 0.0, last_read: 0 })
    }

    fn key_of(mesh: &SculptMesh, verts: &wgpu::Buffer) -> Key {
        Key { verts: verts.clone(), tris: Arc::as_ptr(&mesh.tris) as usize, adj: Arc::as_ptr(&mesh.adj) as usize, n_verts: mesh.pos.len(), n_tris: mesh.tris.len() }
    }

    /// Whether a model's brushes could run here at all: no slots dynamic topology made, and rows as they were built.
    pub fn can_hold(mesh: &SculptMesh) -> bool {
        !mesh.slack && mesh.pages.len() == mesh.pos.len().div_ceil(PAGE) && mesh.adj.rows().is_some_and(|r| r[0].len() == mesh.pos.len() + 1 && r[2].len() == mesh.pos.len() + 1)
    }

    /// Gets a model onto the card, a slice a frame, and keeps it there; true once it is whole and `verts` (the card's copy of the points)
    /// is the one it was made for.
    pub fn prepare(&mut self, mesh: &SculptMesh, verts: &wgpu::Buffer) -> bool {
        if self.res.as_ref().is_some_and(|r| r.key != Self::key_of(mesh, verts)) {
            self.release();
        }
        if self.res.is_none() {
            if !Self::can_hold(mesh) {
                return false;
            }
            self.res = Some(self.make(mesh, verts));
        }
        let res = self.res.as_mut().unwrap();
        if res.stage >= 4 {
            return true;
        }
        let rows = mesh.adj.rows().unwrap();
        let mut budget = PREP_BYTES;
        while budget > 0 && res.stage < 4 {
            let (buf, total, bytes): (&wgpu::Buffer, usize, Box<dyn Fn(usize, usize) -> Vec<u8>>) = match res.stage {
                0 => (&res.tris, mesh.tris.len() * 12, Box::new(|a, b| bytemuck::cast_slice::<[u32; 3], u8>(&mesh.tris[a / 12..b / 12]).to_vec())),
                1 => (&res.adj, (mesh.pos.len() + 1) * 8, {
                    let (a, b) = (rows[0], rows[2]);
                    Box::new(move |x, y| (x / 8..y / 8).flat_map(|v| [a[v], b[v]]).flat_map(u32::to_le_bytes).collect())
                }),
                2 => (&res.vt, rows[1].len() * 4, {
                    let r = rows[1];
                    Box::new(move |x, y| bytemuck::cast_slice::<u32, u8>(&r[x / 4..y / 4]).to_vec())
                }),
                _ => (&res.vn, rows[3].len() * 4, {
                    let r = rows[3];
                    Box::new(move |x, y| bytemuck::cast_slice::<u32, u8>(&r[x / 4..y / 4]).to_vec())
                }),
            };
            let from = res.at;
            // Whole elements only: a triangle is twelve bytes, a vertex's pair eight, a number four.
            let each = [12, 8, 4, 4][res.stage as usize];
            let to = (from + budget).min(total);
            let to = if to < total { to / each * each } else { to };
            if to <= from && to < total {
                // What is left of this frame's share is less than one whole row.
                break;
            }
            if to > from {
                self.queue.write_buffer(buf, from as u64, &bytes(from, to));
                budget = budget.saturating_sub(to - from);
            }
            res.at = to;
            if to >= total {
                res.stage += 1;
                res.at = 0;
            }
        }
        let done = res.stage >= 4;
        if done {
            let b = self.bytes();
            log::info!("brushes on the card: {} triangles, {:.0} MB there", mesh.tris.len(), b as f64 / 1048576.0);
            return true;
        }
        false
    }

    fn make(&self, mesh: &SculptMesh, verts: &wgpu::Buffer) -> Resident {
        let rows = mesh.adj.rows().unwrap();
        let n = mesh.pos.len();
        let pages = mesh.pages.len();
        let buf = |label: &str, bytes: usize, usage: wgpu::BufferUsages| self.device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: bytes.max(16) as u64, usage, mapped_at_creation: false });
        use eframe::wgpu::BufferUsages as U;
        let tris = buf("brush triangles", mesh.tris.len() * 12, U::STORAGE | U::COPY_DST);
        let adj = buf("brush rows", (n + 1) * 8, U::STORAGE | U::COPY_DST);
        let vt = buf("brush vertex triangles", rows[1].len() * 4, U::STORAGE | U::COPY_DST);
        let vn = buf("brush neighbours", rows[3].len() * 4, U::STORAGE | U::COPY_DST);
        let ctl = buf("brush control", (C_DIRTY + 2 + pages * 5) * 4, U::STORAGE | U::COPY_DST);
        let bounds = buf("brush bounds", pages * 32, U::STORAGE | U::COPY_DST | U::COPY_SRC);
        let scratch = buf("brush scratch", LISTCAP * PAGE * 16, U::STORAGE);
        let tables = buf("brush tables", (260 + crate::shape::MAX_SIDE * crate::shape::MAX_SIDE) * 4, U::STORAGE | U::COPY_DST);
        let out = buf("brush out", OUT_WORDS * 4, U::STORAGE | U::COPY_SRC);
        let dummy = buf("brush stand-in", 16, U::STORAGE);
        let bind = bind_group(&self.device, &self.pipes.group0, [verts, &ctl, &bounds, &tris, &adj, &vt, &vn, &dummy, &scratch, &tables, &out]);
        Resident { key: Self::key_of(mesh, verts), verts: verts.clone(), tris, adj, vt, vn, ctl, bounds, scratch, tables, out, start: None, dummy, bind, n_verts: n, n_pages: pages, stage: 0, at: 0 }
    }

    /// Whether a model is whole on the card and `verts` is its points.
    pub fn ready(&self, mesh: &SculptMesh, verts: &wgpu::Buffer) -> bool {
        self.res.as_ref().is_some_and(|r| r.stage >= 4 && r.key == Self::key_of(mesh, verts))
    }

    /// The card's memory this holds, in bytes.
    pub fn bytes(&self) -> usize {
        let Some(r) = &self.res else { return 0 };
        let size = |b: &wgpu::Buffer| b.size() as usize;
        size(&r.tris) + size(&r.adj) + size(&r.vt) + size(&r.vn) + size(&r.ctl) + size(&r.bounds) + size(&r.scratch) + size(&r.tables) + size(&r.out) + r.start.as_ref().map_or(0, size) + self.staging.iter().map(|s| size(&s.buf)).sum::<usize>()
    }

    /// Gives the card what a stroke of `tool` works from: the bounds of every page as they are now, the falloff and the tip, and a copy of the
    /// points where the brush needs one. When the last stroke is still owed pages it doesn't wait for them: the stroke waits (see `next`) and
    /// its dabs are held until they are in. `waiting` says when that is over.
    pub fn begin_stroke(&mut self, mesh: &SculptMesh, tool: Tool, falloff: &Falloff, stamp: Option<&Stamp>) {
        let mut t: Vec<f32> = vec![0.0; 260];
        t[0] = stamp.map_or(0.0, |s| (s.weights().len() as f32).sqrt().round());
        for i in 0..=256 {
            t[1 + i] = falloff.at(i as f32 / 256.0);
        }
        // Rough and Edge, after the falloff (258 and 259).
        t[258] = falloff.rough;
        t[259] = falloff.edge;
        if let Some(s) = stamp {
            t.extend_from_slice(s.weights());
        }
        let next = Next { tool, tables: t };
        if self.clean() {
            self.start(mesh, next);
        } else {
            // One stroke waits at most: the window finishes the last before a third begins.
            debug_assert!(self.next.is_none(), "a stroke began while another was waiting");
            self.held = self.jobs.len();
            self.next = Some(next);
        }
    }

    /// Whether a stroke begun with the last one still owed pages is waiting for them.
    pub fn waiting(&self) -> bool {
        self.next.is_some()
    }

    fn start(&mut self, mesh: &SculptMesh, next: Next) {
        let Some(res) = &mut self.res else { return };
        self.stroke += 1;
        self.tool = Some(next.tool);
        self.grab = None;
        let mut b: Vec<[f32; 4]> = Vec::with_capacity(res.n_pages * 2);
        for p in &mesh.pages {
            b.push([p.min.x, p.min.y, p.min.z, 0.0]);
            b.push([p.max.x, p.max.y, p.max.z, 0.0]);
        }
        self.queue.write_buffer(&res.bounds, 0, bytemuck::cast_slice(&b));
        self.queue.write_buffer(&res.tables, 0, bytemuck::cast_slice(&next.tables));
        if needs_start(next.tool) {
            self.make_start();
        }
    }

    /// Makes the start buffer if there is none (Clay's and Grab's copy of the points as the stroke began, or what each copy of a mirrored stroke has laid).
    fn make_start(&mut self) {
        let Some(res) = &mut self.res else { return };
        if res.start.is_none() {
            let start = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("brush stroke start"), size: (res.n_verts * 16).max(16) as u64, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: false });
            res.bind = bind_group(&self.device, &self.pipes.group0, [&res.verts, &res.ctl, &res.bounds, &res.tris, &res.adj, &res.vt, &res.vn, &start, &res.scratch, &res.tables, &res.out]);
            res.start = Some(start);
        }
    }

    /// Lets go of Clay's and Grab's copy of the points as the stroke began, between strokes (the next that needs it makes another, 3.3 ms of the press at 21 million
    /// triangles). Kept while anything of a stroke is still to go to the card.
    pub fn let_go_of_start(&mut self) {
        if !self.jobs.is_empty() || self.next.is_some() {
            return;
        }
        let Some(res) = &mut self.res else { return };
        if res.start.take().is_some() {
            res.bind = bind_group(&self.device, &self.pipes.group0, [&res.verts, &res.ctl, &res.bounds, &res.tris, &res.adj, &res.vt, &res.vn, &res.dummy, &res.scratch, &res.tables, &res.out]);
        }
    }

    pub fn push(&mut self, job: Job) {
        if let Job::Drag(_) = &job {
            // Only the last drag of a frame matters: each is where the stroke is from where it began. (The last stroke's held ahead of a waiting one stay.)
            let from = if self.next.is_some() { self.held } else { 0 };
            let mut k = 0;
            self.jobs.retain(|j| {
                k += 1;
                k <= from || !matches!(j, Job::Drag(_))
            });
        }
        self.jobs.push(job);
    }

    /// Lets go of whatever is waiting or on its way, for a stroke that is called off (a new model replaced the one it worked on).
    pub fn cancel(&mut self) {
        self.jobs.clear();
        self.next = None;
        self.held = 0;
        if !self.inflight.is_empty() {
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        }
        while let Some(i) = self.inflight.pop_front() {
            let st = &mut self.staging[i];
            if st.ready.swap(false, Ordering::AcqRel) {
                st.buf.unmap();
            }
            st.busy = false;
            st.done = 0;
        }
        self.clean_epoch = self.epoch;
    }

    /// Lets go of the model on the card (it went under the triangle count, or was replaced).
    pub fn release(&mut self) {
        self.cancel();
        self.res = None;
    }

    /// Whether everything the stroke did is on the window's copy: nothing waiting to go, nothing on its way back, and a read since that found nothing left.
    pub fn clean(&self) -> bool {
        self.next.is_none() && self.jobs.is_empty() && self.inflight.is_empty() && self.clean_epoch == self.epoch
    }

    fn uniform_for(&self, res: &Resident, tool: u32, flags: u32, r: f32, strength: f32, reach: f32, layer: f32, search: f32, sign: f32, merged: f32, offset: Vec3, copies: &[CopyJob], planes: &[[f32; 4]], stamp: u32) -> Vec<u8> {
        let mut u = DabU::zeroed();
        u.h0 = [tool, copies.len().min(MAXC) as u32, stamp, flags];
        u.h1 = [res.n_verts as u32, res.n_pages as u32, TAKEMAX as u32, self.stroke];
        u.h2 = [r, strength, reach, layer];
        u.h3 = [search, sign, merged, planes.len().min(4) as f32];
        for (i, pl) in planes.iter().take(4).enumerate() {
            u.planes[i] = *pl;
        }
        u.h4 = [offset.x, offset.y, offset.z, 0.0];
        for (k, c) in copies.iter().take(MAXC).enumerate() {
            let col = |v: glam::Vec3A| [v.x, v.y, v.z, 0.0];
            u.copies[k] = CopyU { c: [c.centre.x, c.centre.y, c.centre.z, search], m0: [c.turn.x_axis.x, c.turn.x_axis.y, c.turn.x_axis.z, c.slots as f32], m1: col(c.turn.y_axis), m2: col(c.turn.z_axis), way: [c.way.x, c.way.y, c.way.z, if c.turn.determinant() < 0.0 { 1.0 } else { 0.0 }], lean: c.lean.map_or([0.0; 4], |l| [l.x, l.y, l.z, 1.0]) };
        }
        let mut bytes = bytemuck::bytes_of(&u).to_vec();
        bytes.resize(SLOT, 0);
        bytes
    }

    /// Sends what is waiting to the card, takes back the pages that have come, and brings the window's copy up to date with them. Returns the
    /// pages it changed (sorted), for what keeps a copy of its own (saving).
    pub fn frame(&mut self, mesh: &mut SculptMesh, mut before: Option<&mut Before>) -> Vec<usize> {
        self.last_ms = 0.0;
        let _ = self.device.poll(wgpu::PollType::Poll);
        let landed = self.land_ready(mesh, before.as_deref_mut());
        if self.res.as_ref().is_none_or(|r| r.stage < 4) {
            self.jobs.clear();
            self.next = None;
            return landed;
        }
        // A waiting stroke goes once the last one's pages are all in (they landed just now, in its before picture); until then only the
        // last one's own dabs go, and reads for what it still owes.
        if self.next.is_some() && self.held == 0 && self.inflight.is_empty() && self.clean_epoch == self.epoch {
            let next = self.next.take().expect("a stroke is waiting");
            self.start(mesh, next);
        }
        let owed = self.epoch != self.clean_epoch;
        let jobs: Vec<Job> = if self.next.is_some() {
            let held = std::mem::take(&mut self.held);
            self.jobs.drain(..held).collect()
        } else {
            std::mem::take(&mut self.jobs)
        };
        if jobs.is_empty() && !owed {
            return landed;
        }
        let started = Instant::now();
        let mut chunks: Vec<&[Job]> = jobs.chunks(SLOTS - 1).collect();
        if chunks.is_empty() {
            chunks.push(&[]);
        }
        let last = chunks.len() - 1;
        for (i, chunk) in chunks.into_iter().enumerate() {
            self.submit(chunk, i == last);
        }
        self.last_submit_ms = started.elapsed().as_secs_f32() * 1000.0;
        if self.time {
            let waited = Instant::now();
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            self.last_ms = waited.elapsed().as_secs_f32() * 1000.0;
        }
        landed
    }

    fn submit(&mut self, jobs: &[Job], extract: bool) {
        // A stroke that keeps what each copy has laid keeps it in the start buffer (cleared page by page as the stroke reaches it, in `prep`).
        if jobs.iter().any(|j| matches!(j, Job::Dab(d) if d.cap)) {
            self.make_start();
        }
        let Some(res) = &self.res else { return };
        let mut slots: Vec<u8> = Vec::with_capacity((jobs.len() + 1) * SLOT);
        let tool_flags = |d: &DabJob| -> (u32, u32) {
            let lean = d.copies.iter().any(|c| c.lean.is_some());
            (code(d.tool).unwrap_or(0), if d.stamped { 2 } else { 0 } | if indexed(d.tool) { 4 } else { 0 } | if lean { 8 } else { 0 } | if d.cap { 16 } else { 0 })
        };
        let mut stamps = Vec::new();
        for job in jobs {
            self.stamp = self.stamp.wrapping_add(1).max(1);
            stamps.push(self.stamp);
            if let Job::Grab { copies, radius, .. } = job {
                self.grab = Some((copies.clone(), *radius));
            }
            match job {
                Job::Dab(d) => {
                    let (t, flags) = tool_flags(d);
                    let r = d.dab.radius;
                    let reach = r * 0.12 * d.dab.strength;
                    let layer = reach * if d.tool == Tool::Clay { 3.0 } else { 4.0 };
                    let search = r * if d.stamped { TIP_REACH } else { 1.0 };
                    slots.extend(self.uniform_for(res, t, flags, r, d.dab.strength, reach, layer, search, if d.dab.invert { -1.0 } else { 1.0 }, d.merged, Vec3::ZERO, &d.copies, &d.planes, self.stamp));
                }
                Job::Grab { copies, radius, .. } => slots.extend(self.uniform_for(res, 6, 4, *radius, 1.0, 0.0, 0.0, *radius, 1.0, 1.0, Vec3::ZERO, copies, &[], self.stamp)),
                Job::Drag(offset) => {
                    let (copies, radius) = self.grab.clone().unwrap_or((Vec::new(), 1.0));
                    slots.extend(self.uniform_for(res, 6, 0, radius, 1.0, 0.0, 0.0, radius, 1.0, 1.0, *offset, &copies, &[], self.stamp));
                }
            }
        }
        let free = if extract { self.staging.iter().position(|s| !s.busy) } else { None };
        if free.is_some() {
            slots.extend(self.uniform_for(res, 0, 0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, Vec3::ZERO, &[], &[], self.stamp));
        }
        // A Grab's pages go where the passes will find them, before any of them runs.
        for job in jobs {
            if let Job::Grab { pages, .. } = job {
                let mut list: Vec<u32> = vec![pages.len().min(LISTCAP) as u32];
                list.extend(pages.iter().take(LISTCAP));
                self.queue.write_buffer(&res.ctl, (C_LIST * 4) as u64, bytemuck::cast_slice(&list));
            }
        }
        self.queue.write_buffer(&self.uniform, 0, &slots);
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("brush") });
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_bind_group(0, &res.bind, &[]);
            let p = &self.pipes.p;
            let pages64 = res.n_pages.div_ceil(64) as u32;
            for (k, job) in jobs.iter().enumerate() {
                pass.set_bind_group(1, &self.uniform_bind, &[(k * SLOT) as u32]);
                match job {
                    Job::Dab(d) => {
                        let mask = d.tool == Tool::Mask;
                        let go = |pass: &mut wgpu::ComputePass, name: &str, groups: u32| {
                            pass.set_pipeline(&p[name]);
                            pass.dispatch_workgroups(groups, 1, 1);
                        };
                        go(&mut pass, "begin", 1);
                        go(&mut pass, "pick_pages", pages64);
                        go(&mut pass, "prep", LISTCAP as u32);
                        // The mask with no tip needs no surface under it.
                        if !mask || d.stamped {
                            go(&mut pass, "surf_a", LISTCAP as u32);
                            go(&mut pass, "surf_b", MAXC as u32);
                        }
                        go(&mut pass, "apply1", LISTCAP as u32);
                        if d.tool == Tool::Smooth {
                            go(&mut pass, "apply2", LISTCAP as u32);
                        }
                        if !mask {
                            go(&mut pass, "finish", (LISTCAP + RINGCAP / 256) as u32);
                        }
                    }
                    Job::Grab { .. } => {
                        pass.set_pipeline(&p["prep"]);
                        pass.dispatch_workgroups(LISTCAP as u32, 1, 1);
                    }
                    Job::Drag(_) => {
                        for (name, groups) in [("begin_ring", 1), ("prep", LISTCAP as u32), ("grab_apply", LISTCAP as u32), ("finish", (LISTCAP + RINGCAP / 256) as u32)] {
                            pass.set_pipeline(&p[name]);
                            pass.dispatch_workgroups(groups, 1, 1);
                        }
                    }
                }
            }
            if free.is_some() {
                pass.set_bind_group(1, &self.uniform_bind, &[(jobs.len() * SLOT) as u32]);
                pass.set_pipeline(&p["extract_args"]);
                pass.dispatch_workgroups(1, 1, 1);
                pass.set_pipeline(&p["extract"]);
                pass.dispatch_workgroups(TAKEMAX as u32, 1, 1);
            }
        }
        self.epoch += jobs.len() as u64;
        if let Some(i) = free {
            let st = &mut self.staging[i];
            enc.copy_buffer_to_buffer(&res.out, 0, &st.buf, 0, (OUT_WORDS * 4) as u64);
            st.busy = true;
            st.epoch = self.epoch;
            st.ready.store(false, Ordering::Release);
            let ready = st.ready.clone();
            self.queue.submit([enc.finish()]);
            st.buf.slice(..).map_async(wgpu::MapMode::Read, move |r| ready.store(r.is_ok(), Ordering::Release));
            self.inflight.push_back(i);
        } else {
            self.queue.submit([enc.finish()]);
        }
    }

    /// Brings the window's copy up to date with every read that has come back, oldest first.
    fn land_ready(&mut self, mesh: &mut SculptMesh, mut before: Option<&mut Before>) -> Vec<usize> {
        let mut pages: Vec<usize> = Vec::new();
        let mut moved: Vec<u32> = Vec::new();
        let began = Instant::now();
        let mut any = false;
        while let Some(&i) = self.inflight.front() {
            if !self.staging[i].ready.load(Ordering::Acquire) {
                break;
            }
            // A read is a few hundred pages and takes a few milliseconds to put into the window's copy (more when every point in them moved, and the
            // before picture keeps each): it goes in a slice of pages at a time and what is over waits for the next frame, so a stroke that has
            // fallen behind doesn't land it all in one (25 ms). One slice always goes.
            if any && began.elapsed().as_secs_f32() * 1000.0 > self.land_ms {
                break;
            }
            any = true;
            let (left, epoch, whole) = {
                let st = &mut self.staging[i];
                let view = st.buf.slice(..).get_mapped_range().expect("a read that came back maps");
                // Only the words of the slice are copied out of the mapping (the card's memory is slow to read a point at a time from many cores).
                let head: Vec<u32> = bytemuck::pod_collect_to_vec(&view[..(2 + TAKEMAX) * 4]);
                let n = (head[0] as usize).min(TAKEMAX);
                let to = (st.done + LAND_PAGES).min(n);
                let from = 2 + TAKEMAX + st.done * PAGE_WORDS;
                let data: Vec<u32> = bytemuck::pod_collect_to_vec(&view[from * 4..(2 + TAKEMAX + to * PAGE_WORDS) * 4]);
                let left = Self::land(&head, &data, st.done..to, mesh, before.as_deref_mut(), self.tool, &mut pages, &mut moved);
                st.done = to;
                (left, st.epoch, to >= n)
            };
            if !whole {
                continue;
            }
            let st = &mut self.staging[i];
            st.done = 0;
            self.inflight.pop_front();
            st.buf.unmap();
            st.busy = false;
            st.ready.store(false, Ordering::Release);
            if left == 0 {
                self.clean_epoch = self.clean_epoch.max(epoch);
            }
        }
        pages.sort_unstable();
        pages.dedup();
        if !pages.is_empty() && !moved.is_empty() {
            mesh.refit(&pages, &moved);
        }
        self.last_read = pages.len();
        pages
    }

    /// One read's pages into the window's copy: the points that moved (kept for undo as they were), their normals, and the mask. Returns how many pages the card still holds that it didn't send.
    fn land(words: &[u32], data: &[u32], range: std::ops::Range<usize>, mesh: &mut SculptMesh, mut before: Option<&mut Before>, tool: Option<Tool>, pages: &mut Vec<usize>, moved: &mut Vec<u32>) -> u32 {
        use rayon::prelude::*;
        let left = words[1];
        let masking = tool == Some(Tool::Mask);
        if masking {
            mesh.mask.ensure(mesh.pos.len());
        }
        let snorm = |x: u32| ((x as u16 as i16) as f32 / 32767.0).clamp(-1.0, 1.0);
        // What differs, a page a core (most of a page's points are where they were).
        let this = &*mesh;
        let first = range.start;
        // A page number the model doesn't have is a bad read: it is refused and counted, and the pages beside it still go in.
        let (real, bad): (Vec<usize>, Vec<usize>) = range.partition(|&i| (words[2 + i] as usize) < this.pages.len());
        if !bad.is_empty() {
            let names: Vec<u32> = bad.iter().map(|&i| words[2 + i]).collect();
            crate::mesh::reject_pages("a read from the card", bad.len(), &format!("count {}, left {}, pages {names:?} of {}", words[0], words[1], this.pages.len()));
        }
        let diffs: Vec<(usize, Vec<(u32, Vec3)>, Vec<(u32, Vec3)>, Vec<(u32, f32)>)> = real
            .into_par_iter()
            .map(|i| {
                let page = words[2 + i] as usize;
                let data = &data[(i - first) * PAGE_WORDS..];
                let (mut places, mut normals, mut masks) = (Vec::new(), Vec::new(), Vec::new());
                for (j, v) in this.page_range(page).enumerate() {
                    let w = &data[j * 5..j * 5 + 5];
                    if masking {
                        let byte = (w[4] >> 16) & 255;
                        let old = this.mask.get(v);
                        if (old * 255.0).round() as u32 != byte {
                            masks.push((v as u32, byte as f32 / 255.0));
                        }
                        continue;
                    }
                    let p = Vec3::new(f32::from_bits(w[0]), f32::from_bits(w[1]), f32::from_bits(w[2]));
                    if p != this.pos[v] {
                        places.push((v as u32, p));
                    }
                    if this.alive(v) {
                        let nn = Vec3::new(snorm(w[3]), snorm(w[3] >> 16), snorm(w[4])).normalize_or(Vec3::Y);
                        if nn.distance_squared(this.nrm[v]) > 1e-9 {
                            normals.push((v as u32, nn));
                        }
                    }
                }
                (page, places, normals, masks)
            })
            .collect();
        for (page, places, normals, masks) in diffs {
            for (v, p) in places {
                if let Some(b) = before.as_deref_mut() {
                    b.keep(v, mesh.pos[v as usize], mesh.nrm[v as usize], &mesh.layers);
                }
                mesh.pos[v as usize] = p;
                moved.push(v);
            }
            for (v, nn) in normals {
                mesh.nrm[v as usize] = nn;
            }
            for (v, m) in masks {
                if let Some(b) = before.as_deref_mut() {
                    b.keep_mask(v, mesh.mask.get(v as usize));
                }
                mesh.mask.set(v as usize, m);
            }
            pages.push(page);
        }
        left
    }

    /// Waits for the card to finish and every page of one stroke to come back (a test, or a stroke that can't wait); the window uses `frame` and
    /// looks at `clean` and `waiting`. With a stroke waiting this is the last stroke's pages, and the waiting one is let go (not finished).
    pub fn flush_blocking(&mut self, mesh: &mut SculptMesh, mut before: Option<&mut Before>) {
        // Everything comes back before this returns, whatever it takes a frame.
        self.land_ms = f32::INFINITY;
        let was_waiting = self.waiting();
        for _ in 0..10_000 {
            if if was_waiting { !self.waiting() } else { self.clean() } {
                break;
            }
            self.frame(mesh, before.as_deref_mut());
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        }
        self.land_ms = LAND_MS;
    }

    /// The card's page bounds, for the tests.
    #[cfg(test)]
    pub fn read_bounds(&self) -> Vec<[f32; 4]> {
        let Some(res) = &self.res else { return Vec::new() };
        let size = res.bounds.size();
        let read = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("read bounds"), size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(&res.bounds, 0, &read, 0, size);
        self.queue.submit([enc.finish()]);
        read.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let data = read.slice(..).get_mapped_range().unwrap();
        bytemuck::pod_collect_to_vec(&data[..])
    }
}

/// The buffers a pass works with, in the order `brush.wgsl` numbers them: points, control, bounds, triangles, rows, vertex triangles, neighbours, start, scratch, tables, out.
fn bind_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, all: [&wgpu::Buffer; 11]) -> wgpu::BindGroup {
    let entries: Vec<_> = all.iter().enumerate().map(|(i, b)| wgpu::BindGroupEntry { binding: i as u32, resource: b.as_entire_binding() }).collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("brush buffers"), layout, entries: &entries })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::{Dirty, Stroke};
    use crate::gputests::{card, GPU};
    use crate::renderer::Renderer;
    use crate::shape::{Made, Shape, Tip};
    use glam::Affine3A;

    /// A sphere with bumps and a patch of mask, the same every time.
    fn bumpy() -> SculptMesh {
        bumpy_at(6)
    }

    fn bumpy_at(level: u32) -> SculptMesh {
        let mut m = SculptMesh::icosphere(level, 1.0);
        let pos = m.pos.iter().map(|p| *p * (1.0 + 0.02 * (p.x * 9.0).sin() * (p.y * 7.0).cos())).collect();
        m.set_positions(pos);
        m.mask.ensure(m.pos.len());
        for v in 0..m.pos.len() {
            if m.pos[v].x > 0.6 {
                m.mask.set(v, 102.0 / 255.0);
            }
        }
        m
    }

    fn mirror_x() -> Affine3A {
        Affine3A::from_scale(Vec3::new(-1.0, 1.0, 1.0))
    }

    fn dabs(at: Vec3, n: usize) -> Vec<Dab> {
        (0..n).map(|i| Dab { centre: (at + Vec3::new(0.0, 0.03 * i as f32, 0.0)).normalize(), radius: 0.3, strength: 0.7, invert: i % 4 == 3 }).collect()
    }

    /// The same dabs on the processor and on the card; None where there is no card.
    fn both(tool: Tool, copies: Vec<Affine3A>, dabs: &[Dab], tip: Option<Made>, drag: Option<Vec3>) -> Option<(SculptMesh, SculptMesh, SculptMesh)> {
        both_at(6, false, tool, copies, dabs, tip, drag)
    }

    /// `both` on a sphere of this detail; `paced` sends each dab in a frame of its own (with a read after it) instead of all at once, as a window that falls behind does.
    fn both_at(level: u32, paced: bool, tool: Tool, copies: Vec<Affine3A>, dabs: &[Dab], tip: Option<Made>, drag: Option<Vec3>) -> Option<(SculptMesh, SculptMesh, SculptMesh)> {
        let rs = card()?;
        let untouched = bumpy_at(level);
        let (falloff, round, rough, edge) = SHAPED.with(|c| c.borrow().clone());
        let shape = Shape { tip: tip.map(Tip::made), falloff, round, rough, edge, ..Shape::default() };
        let mut cpu = bumpy_at(level);
        let mut dirty = Dirty::default();
        let mut s = Stroke::begin(tool, &cpu, Before::default());
        s.symmetry(copies.clone());
        // Where the card merges each dab's copies by themselves (see `Stroke::card_caps`), the processor it is held to does too.
        if !s.card_caps() {
            s.per_dab();
        }
        s.shaped(shape.clone(), Vec3::X);
        if let Some(offset) = drag {
            s.grab(&cpu, dabs[0]);
            dirty.begin(cpu.pos.len());
            s.drag(&mut cpu, offset, &mut dirty);
            dirty.finish(&mut cpu);
        } else {
            for &d in dabs {
                dirty.begin(cpu.pos.len());
                s.dab(&mut cpu, d, &mut dirty);
                dirty.finish(&mut cpu);
            }
        }
        let mut gpu = bumpy_at(level);
        let mut r = Renderer::new(&rs.device, &rs.queue);
        r.set_mesh(&rs.device, &rs.queue, &gpu);
        let verts = r.vertex_buffer().expect("the points are on the card").clone();
        let mut g = GpuBrush::new(rs.device.clone(), rs.queue.clone()).expect("the card binds enough buffers");
        let mut spins = 0;
        while !g.prepare(&gpu, &verts) {
            spins += 1;
            assert!(spins < 10_000, "the model never got onto the card");
        }
        let mut s = Stroke::begin(tool, &gpu, Before::default());
        s.symmetry(copies);
        s.shaped(shape.clone(), Vec3::X);
        assert!(s.gpu_ok());
        g.begin_stroke(&gpu, tool, &shape.weighing(), shape.stamp());
        if let Some(offset) = drag {
            g.push(s.gpu_grab(&gpu, dabs[0]).expect("few enough pages"));
            g.flush_blocking(&mut gpu, Some(&mut s.before));
            g.push(Job::Drag(offset));
        } else {
            for &d in dabs {
                g.push(s.gpu_dab(d));
                if paced {
                    g.frame(&mut gpu, Some(&mut s.before));
                }
            }
        }
        g.flush_blocking(&mut gpu, Some(&mut s.before));
        assert!(g.clean());
        // The bounds the card keeps are the bounds of what is there.
        let bounds = g.read_bounds();
        for (p, b) in gpu.pages.iter().enumerate() {
            let (lo, hi) = (Vec3::from_slice(&bounds[p * 2][..3]), Vec3::from_slice(&bounds[p * 2 + 1][..3]));
            assert!(lo.distance(b.min) < 1e-4 && hi.distance(b.max) < 1e-4, "page {p}: the card has {lo} to {hi}, the points are in {} to {}", b.min, b.max);
        }
        // What came back is on the card: drawing it again from the window's copy gives the same points.
        Some((untouched, cpu, gpu))
    }

    fn check(what: &str, tool: Tool, copies: Vec<Affine3A>, dabs: &[Dab], tip: Option<Made>, drag: Option<Vec3>) {
        check_within(what, tool, copies, dabs, tip, drag, 2e-4, 2e-3);
    }

    /// `check`, with how far a point and a normal may be from the processor's.
    #[allow(clippy::too_many_arguments)]
    fn check_within(what: &str, tool: Tool, copies: Vec<Affine3A>, dabs: &[Dab], tip: Option<Made>, drag: Option<Vec3>, far: f32, far_n: f32) {
        let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
        let Some((start, cpu, gpu)) = both(tool, copies, dabs, tip, drag) else { return };
        let (mut moved, mut worst, mut worst_n, mut worst_mask) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for v in 0..cpu.pos.len() {
            moved = moved.max(cpu.pos[v].distance(start.pos[v]));
            worst = worst.max(cpu.pos[v].distance(gpu.pos[v]));
            worst_n = worst_n.max(cpu.nrm[v].distance(gpu.nrm[v]));
            worst_mask = worst_mask.max((cpu.mask.get(v) - gpu.mask.get(v)).abs());
        }
        eprintln!("{what}: moved {moved:.4}, card and processor differ by {worst:.2e} in places, {worst_n:.2e} in normals, {worst_mask:.4} in the mask");
        if tool == Tool::Mask {
            let painted = (0..gpu.pos.len()).map(|v| (gpu.mask.get(v) - start.mask.get(v)).abs()).fold(0.0f32, f32::max);
            assert!(painted > 0.1, "{what}: the mask is where it was ({painted})");
        } else {
            assert!(moved > 0.001, "{what}: the brush moved nothing ({moved})");
        }
        assert!(worst < far, "{what}: a point is {worst} from where the processor put it");
        assert!(worst_n < far_n, "{what}: a normal is {worst_n} from the processor's");
        assert!(worst_mask <= 1.0 / 255.0 + 1e-4 + if tool == Tool::Mask { 0.02 } else { 0.0 }, "{what}: the mask is {worst_mask} from the processor's");
    }

    thread_local! {
        /// The falloff, Round, Rough and Edge `both_at` gives its brush (the usual unless a test sets them).
        static SHAPED: std::cell::RefCell<(crate::shape::Falloff, f32, f32, f32)> = std::cell::RefCell::new((crate::shape::Falloff::default(), 0.0, 0.0, 0.0));
    }

    #[test]
    fn gpu_brush_dig_with_a_hard_round_rough_circle_matches_the_processor() {
        SHAPED.with(|c| *c.borrow_mut() = (crate::shape::Falloff::of(crate::shape::Profile::Hard), 0.4, 0.8, 0.0));
        let dabs: Vec<Dab> = dabs(Vec3::new(0.7, 0.4, 0.5), 6).into_iter().map(|d| Dab { invert: true, ..d }).collect();
        // The card reads the falloff from a table of 256 steps and a sphere's rim is steep, so with Round the points differ a little more than
        // with the usual falloff (the grain itself is the same bit for bit: rough alone is within the usual).
        check_within("dig, hard, round, rough", Tool::Draw, vec![], &dabs, None, None, 6e-4, 1.2e-2);
        SHAPED.with(|c| *c.borrow_mut() = (crate::shape::Falloff::default(), 0.0, 0.0, 0.0));
    }

    #[test]
    fn gpu_brush_dig_with_a_ragged_rough_edge_matches_the_processor() {
        SHAPED.with(|c| *c.borrow_mut() = (crate::shape::Falloff::of(crate::shape::Profile::Hard), 0.0, 0.5, 1.0));
        let dabs: Vec<Dab> = dabs(Vec3::new(0.7, 0.4, 0.5), 6).into_iter().map(|d| Dab { invert: true, ..d }).collect();
        check("dig, hard, rough, ragged edge", Tool::Draw, vec![], &dabs, None, None);
        SHAPED.with(|c| *c.borrow_mut() = (crate::shape::Falloff::default(), 0.0, 0.0, 0.0));
    }

    #[test]
    fn gpu_brush_draw_matches_the_processor() {
        check("draw", Tool::Draw, vec![], &dabs(Vec3::new(0.7, 0.4, 0.5), 6), None, None);
    }

    #[test]
    fn gpu_brush_clay_matches_the_processor_and_keeps_its_cap() {
        check("clay", Tool::Clay, vec![], &dabs(Vec3::new(0.3, 0.8, 0.4), 12), None, None);
    }

    #[test]
    fn gpu_brush_inflate_matches_the_processor() {
        check("inflate", Tool::Inflate, vec![], &dabs(Vec3::new(-0.5, 0.5, 0.7), 5), None, None);
    }

    #[test]
    fn gpu_brush_smooth_matches_the_processor() {
        check("smooth", Tool::Smooth, vec![], &dabs(Vec3::new(0.2, 0.6, 0.7), 5), None, None);
    }

    #[test]
    fn gpu_brush_flatten_matches_the_processor() {
        check("flatten", Tool::Flatten, vec![], &dabs(Vec3::new(0.4, 0.5, 0.6), 5), None, None);
    }

    #[test]
    fn gpu_brush_mask_matches_the_processor() {
        check("mask", Tool::Mask, vec![], &dabs(Vec3::new(0.6, 0.5, 0.5), 5), None, None);
    }

    #[test]
    fn gpu_brush_grab_matches_the_processor() {
        check("grab", Tool::Grab, vec![], &dabs(Vec3::new(0.5, 0.5, 0.6), 1), None, Some(Vec3::new(0.1, 0.15, 0.05)));
    }

    /// Dabs that reach every page of the sphere (the whole of it is under each), one after another with a read after each, on a model with more pages than a read holds:
    /// the read is always behind, so the pages it took are touched again before the rest are read. The card's queue of pages to read back used to run out of its own
    /// room that way and name pages the model doesn't have (a crash in `refit`).
    #[test]
    fn gpu_brush_reads_that_fall_behind_never_name_a_page_the_model_lacks() {
        let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
        let before = crate::mesh::rejected_pages();
        let everywhere: Vec<Dab> = (0..14).map(|i| Dab { centre: Vec3::new(0.2 * (i % 3) as f32, 1.0, 0.1 * i as f32).normalize(), radius: 2.5, strength: 0.15, invert: i % 5 == 4 }).collect();
        let Some((_, cpu, gpu)) = both_at(8, true, Tool::Draw, vec![], &everywhere, None, None) else { return };
        assert!(gpu.pages.len() > TAKEMAX * 2, "the model has {} pages: too few for a read to leave pages behind", gpu.pages.len());
        assert_eq!(crate::mesh::rejected_pages(), before, "a read named a page the model doesn't have");
        let worst = (0..cpu.pos.len()).map(|v| cpu.pos[v].distance(gpu.pos[v])).fold(0.0f32, f32::max);
        assert!(worst < 2e-3, "a point is {worst} from where the processor put it");
    }

    /// Many quick strokes one on the heels of another (each press sets the last to one side to finish, as the window does), some of them called off half way (as a new
    /// model does), the reads always behind: no read names a page the model lacks, and what the card holds at the end is what the window's copy holds.
    #[test]
    fn gpu_brush_many_quick_strokes_and_call_offs_leave_no_bad_read() {
        let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rs) = card() else { return };
        let before = crate::mesh::rejected_pages();
        let mut mesh = bumpy_at(8);
        let mut r = Renderer::new(&rs.device, &rs.queue);
        r.set_mesh(&rs.device, &rs.queue, &mesh);
        let verts = r.vertex_buffer().expect("the points are on the card").clone();
        let mut g = GpuBrush::new(rs.device.clone(), rs.queue.clone()).expect("the card binds enough buffers");
        let mut spins = 0;
        while !g.prepare(&mesh, &verts) {
            spins += 1;
            assert!(spins < 10_000, "the model never got onto the card");
        }
        let shape = Shape::default();
        let mut last: Option<Stroke> = None;
        let mut finishing: Option<Stroke> = None;
        // The window's frame: reads land in the stroke set to one side until the new one goes.
        let frame = |g: &mut GpuBrush, mesh: &mut SculptMesh, s: &mut Stroke, finishing: &mut Option<Stroke>| {
            g.frame(mesh, Some(&mut finishing.as_mut().unwrap_or(s).before));
            if !g.waiting() {
                *finishing = None;
            }
        };
        for k in 0..24u32 {
            let mut s = Stroke::begin(Tool::Draw, &mesh, Before::default());
            s.shaped(shape.clone(), Vec3::X);
            // A stroke still finishing from before is finished now, and the last is set to one side if it is owed pages.
            if let Some(mut f) = finishing.take() {
                g.flush_blocking(&mut mesh, Some(&mut f.before));
            }
            if !g.clean() {
                finishing = last.take();
            }
            g.begin_stroke(&mesh, Tool::Draw, &shape.falloff, shape.stamp());
            for i in 0..(3 + k % 4) {
                let at = Vec3::new(0.3 * (k % 5) as f32, 1.0, 0.2 * i as f32).normalize();
                g.push(s.gpu_dab(Dab { centre: at, radius: if k % 2 == 0 || i % 2 == 0 { 2.5 } else { 0.4 }, strength: 0.1, invert: k % 3 == 2 }));
                if k % 2 == 0 || i % 2 == 1 {
                    frame(&mut g, &mut mesh, &mut s, &mut finishing);
                }
            }
            frame(&mut g, &mut mesh, &mut s, &mut finishing);
            if k == 11 {
                if let Some(mut f) = finishing.take() {
                    g.flush_blocking(&mut mesh, Some(&mut f.before));
                }
                // Before any is called off the card and the window's copy are the same: the card's bounds are the bounds of the window's points.
                g.flush_blocking(&mut mesh, Some(&mut s.before));
                let bounds = g.read_bounds();
                for (p, b) in mesh.pages.iter().enumerate() {
                    let (lo, hi) = (Vec3::from_slice(&bounds[p * 2][..3]), Vec3::from_slice(&bounds[p * 2 + 1][..3]));
                    assert!(lo.distance(b.min) < 1e-4 && hi.distance(b.max) < 1e-4, "page {p}: the card has {lo} to {hi}, the points are in {} to {}", b.min, b.max);
                }
            }
            if k > 11 && k % 4 == 3 {
                g.cancel();
                finishing = None;
            }
            last = Some(s);
        }
        if let Some(mut f) = finishing.take() {
            g.flush_blocking(&mut mesh, Some(&mut f.before));
        }
        g.flush_blocking(&mut mesh, last.as_mut().map(|s| &mut s.before));
        assert_eq!(crate::mesh::rejected_pages(), before, "a read named a page the model doesn't have");
    }

    /// A press that comes while the last stroke is owed pages doesn't wait for them: the new stroke waits on the card, each read lands in the
    /// before picture of the stroke that made it, and undoing the two in turn gives back the model after the first and then the model as it was.
    #[test]
    fn gpu_brush_a_stroke_begun_before_the_last_is_in_keeps_each_undo_its_own() {
        let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rs) = card() else { return };
        let shape = Shape::default();
        let dab = |i: usize, invert: bool| Dab { centre: Vec3::new(0.1 * i as f32, 1.0, 0.0).normalize(), radius: 0.5, strength: 0.6, invert };
        // Two strokes over the same clay, the second begun with the first's last dabs still on the card (`quick`), or after it is all in.
        let run = |quick: bool| {
            let mut mesh = bumpy_at(7);
            let mut r = Renderer::new(&rs.device, &rs.queue);
            r.set_mesh(&rs.device, &rs.queue, &mesh);
            let verts = r.vertex_buffer().expect("the points are on the card").clone();
            let mut g = GpuBrush::new(rs.device.clone(), rs.queue.clone()).expect("the card binds enough buffers");
            let mut spins = 0;
            while !g.prepare(&mesh, &verts) {
                spins += 1;
                assert!(spins < 10_000, "the model never got onto the card");
            }
            let mut one = Stroke::begin(Tool::Draw, &mesh, Before::default());
            one.shaped(shape.clone(), Vec3::X);
            g.begin_stroke(&mesh, Tool::Draw, &shape.falloff, shape.stamp());
            for i in 0..6 {
                g.push(one.gpu_dab(dab(i, false)));
                g.frame(&mut mesh, Some(&mut one.before));
            }
            if !quick {
                g.flush_blocking(&mut mesh, Some(&mut one.before));
            }
            let mut two = Stroke::begin(Tool::Draw, &mesh, Before::default());
            two.shaped(shape.clone(), Vec3::X);
            g.begin_stroke(&mesh, Tool::Draw, &shape.falloff, shape.stamp());
            assert_eq!(g.waiting(), quick, "a stroke waits on the card only when the last is owed pages");
            let mut finishing = quick;
            for i in 0..6 {
                g.push(two.gpu_dab(dab(5 - i, true)));
                g.frame(&mut mesh, Some(if finishing { &mut one.before } else { &mut two.before }));
                finishing &= g.waiting();
            }
            if finishing {
                g.flush_blocking(&mut mesh, Some(&mut one.before));
            }
            g.flush_blocking(&mut mesh, Some(&mut two.before));
            assert!(g.clean());
            let both = mesh.pos.clone();
            for (k, &v) in two.before.verts.iter().enumerate() {
                mesh.pos[v as usize] = two.before.pos[k];
            }
            let first = mesh.pos.clone();
            for (k, &v) in one.before.verts.iter().enumerate() {
                mesh.pos[v as usize] = one.before.pos[k];
            }
            (both, first, mesh.pos.clone())
        };
        let (Some(quick), Some(slow)) = (Some(run(true)), Some(run(false))) else { return };
        let untouched = bumpy_at(7).pos;
        let worst = |a: &[Vec3], b: &[Vec3]| a.iter().zip(b).map(|(p, q)| p.distance(*q)).fold(0.0f32, f32::max);
        assert!(worst(&slow.0, &untouched) > 1e-3, "the strokes moved the clay");
        assert!(worst(&quick.0, &slow.0) < 1e-5, "both strokes: {} from the strokes one after the other", worst(&quick.0, &slow.0));
        assert!(worst(&quick.1, &slow.1) < 1e-5, "the second undone: {} from the first stroke alone", worst(&quick.1, &slow.1));
        assert!(worst(&quick.2, &untouched) < 1e-6, "both undone: {} from the model as it was", worst(&quick.2, &untouched));
        assert!(worst(&slow.2, &untouched) < 1e-6);
    }

    #[test]
    fn gpu_brush_clay_after_its_start_copy_is_let_go_of_matches_the_processor() {
        let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rs) = card() else { return };
        let shape = Shape::default();
        let dab = |i: usize| Dab { centre: Vec3::new(0.3, 0.8, 0.4 + 0.03 * i as f32).normalize(), radius: 0.4, strength: 0.7, invert: false };
        // Two Clay strokes over the same clay, the card's copy of the points as the stroke began let go of between them.
        let mut cpu = bumpy_at(6);
        let mut dirty = Dirty::default();
        for _ in 0..2 {
            let mut s = Stroke::begin(Tool::Clay, &cpu, Before::default());
            s.shaped(shape.clone(), Vec3::X);
            for i in 0..8 {
                dirty.begin(cpu.pos.len());
                s.dab(&mut cpu, dab(i), &mut dirty);
                dirty.finish(&mut cpu);
            }
        }
        let mut gpu = bumpy_at(6);
        let mut r = Renderer::new(&rs.device, &rs.queue);
        r.set_mesh(&rs.device, &rs.queue, &gpu);
        let verts = r.vertex_buffer().expect("the points are on the card").clone();
        let mut g = GpuBrush::new(rs.device.clone(), rs.queue.clone()).expect("the card binds enough buffers");
        let mut spins = 0;
        while !g.prepare(&gpu, &verts) {
            spins += 1;
            assert!(spins < 10_000, "the model never got onto the card");
        }
        let empty = g.bytes();
        for _ in 0..2 {
            let mut s = Stroke::begin(Tool::Clay, &gpu, Before::default());
            s.shaped(shape.clone(), Vec3::X);
            g.begin_stroke(&gpu, Tool::Clay, &shape.falloff, shape.stamp());
            assert!(g.bytes() >= empty + gpu.pos.len() * 16, "a Clay stroke has its copy of the points");
            for i in 0..8 {
                g.push(s.gpu_dab(dab(i)));
                g.frame(&mut gpu, Some(&mut s.before));
            }
            g.flush_blocking(&mut gpu, Some(&mut s.before));
            g.let_go_of_start();
            assert_eq!(g.bytes(), empty, "the copy goes with the stroke");
        }
        let worst = cpu.pos.iter().zip(&gpu.pos).map(|(p, q)| p.distance(*q)).fold(0.0f32, f32::max);
        let moved = cpu.pos.iter().zip(&bumpy_at(6).pos).map(|(p, q)| p.distance(*q)).fold(0.0f32, f32::max);
        assert!(moved > 0.001, "the strokes moved nothing");
        assert!(worst < 2e-4, "a point is {worst} from where the processor put it");
    }

    /// What a Clay stroke's press costs when its copy of the points has to be made again (it was let go of after the stroke before) against kept, at
    /// `GPU_PRESS_LEVEL` (10 by default): the press and its first frame, waited for on the card. `cargo test --release gpu_brush_start_copy_timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn gpu_brush_start_copy_timing() {
        let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rs) = card() else { return };
        let level = std::env::var("GPU_PRESS_LEVEL").ok().and_then(|v| v.parse().ok()).unwrap_or(10);
        let mut mesh = SculptMesh::icosphere(level, 1.0);
        let mut r = Renderer::new(&rs.device, &rs.queue);
        r.set_mesh(&rs.device, &rs.queue, &mesh);
        let verts = r.vertex_buffer().expect("the points are on the card").clone();
        let mut g = GpuBrush::new(rs.device.clone(), rs.queue.clone()).expect("the card binds enough buffers");
        while !g.prepare(&mesh, &verts) {}
        let shape = Shape::default();
        let ms = |t: Instant| t.elapsed().as_secs_f32() * 1000.0;
        for let_go in [false, true, false, true, false, true, false, true] {
            let mut s = Stroke::begin(Tool::Clay, &mesh, Before::default());
            s.shaped(shape.clone(), Vec3::X);
            let had = g.bytes();
            let t = Instant::now();
            g.begin_stroke(&mesh, Tool::Clay, &shape.falloff, shape.stamp());
            let press = ms(t);
            let made = g.bytes() > had;
            g.push(s.gpu_dab(Dab { centre: Vec3::new(0.3, 0.8, 0.4).normalize(), radius: 0.2, strength: 0.5, invert: false }));
            let t = Instant::now();
            g.frame(&mut mesh, Some(&mut s.before));
            let frame = ms(t);
            let _ = rs.device.poll(wgpu::PollType::wait_indefinitely());
            let card = ms(t);
            g.flush_blocking(&mut mesh, Some(&mut s.before));
            if let_go {
                g.let_go_of_start();
            }
            println!("{:12}: the press {press:6.2} ms, its first frame {frame:6.2} ms, done on the card {card:6.2} ms, {} MB on the card after", if made { "copy made" } else { "copy kept" }, g.bytes() >> 20);
        }
    }

    /// What a press right after a lift costs the window at `GPU_PRESS_LEVEL` (10 by default, 21 million triangles): a frame of a fast stroke
    /// (16 wide dabs) goes, then the pen comes down again. Waiting for the last stroke's pages (as the press did) against the stroke waiting
    /// on the card. `cargo test --release gpu_brush_press_timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn gpu_brush_press_timing() {
        let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rs) = card() else { return };
        let level = std::env::var("GPU_PRESS_LEVEL").ok().and_then(|v| v.parse().ok()).unwrap_or(10);
        let mut mesh = SculptMesh::icosphere(level, 1.0);
        let mut r = Renderer::new(&rs.device, &rs.queue);
        r.set_mesh(&rs.device, &rs.queue, &mesh);
        let verts = r.vertex_buffer().expect("the points are on the card").clone();
        let mut g = GpuBrush::new(rs.device.clone(), rs.queue.clone()).expect("the card binds enough buffers");
        while !g.prepare(&mesh, &verts) {}
        let shape = Shape::default();
        let ms = |t: Instant| t.elapsed().as_secs_f32() * 1000.0;
        // 0: the pen stays up (the last stroke's pages land over the next frames, for what those frames cost on their own); 1: the press waits; 2: it doesn't.
        for mode in [0, 1, 2, 0, 1, 2, 0, 1, 2] {
            let wait = mode == 1;
            let mut one = Stroke::begin(Tool::Draw, &mesh, Before::default());
            one.shaped(shape.clone(), Vec3::X);
            g.begin_stroke(&mesh, Tool::Draw, &shape.falloff, shape.stamp());
            for i in 0..16 {
                let a = i as f32 * 0.2;
                g.push(one.gpu_dab(Dab { centre: Vec3::new(a.cos(), 0.3, a.sin()).normalize(), radius: 0.35, strength: 0.5, invert: false }));
            }
            g.frame(&mut mesh, Some(&mut one.before));
            // (The window reuses a before picture, so making one isn't timed.)
            let mut two = Stroke::begin(Tool::Draw, &mesh, Before::default());
            two.shaped(shape.clone(), Vec3::X);
            let t = Instant::now();
            if wait {
                g.flush_blocking(&mut mesh, Some(&mut one.before));
            }
            if mode > 0 {
                g.begin_stroke(&mesh, Tool::Draw, &shape.falloff, shape.stamp());
            }
            let press = ms(t);
            // The frames after it, as the window would run them (each lands at most a few milliseconds of reads).
            let mut worst: f32 = 0.0;
            let mut frames = 0;
            let mut finishing = mode != 1;
            while !g.clean() && frames < 500 {
                let t = Instant::now();
                g.frame(&mut mesh, Some(if finishing { &mut one.before } else { &mut two.before }));
                finishing &= g.waiting();
                worst = worst.max(ms(t));
                frames += 1;
                std::thread::sleep(std::time::Duration::from_millis(4));
            }
            println!("{:28}: the press {press:6.2} ms, then {frames} frames to finish, the worst {worst:5.2} ms", ["no press", "waiting for the last stroke", "the stroke waits on the card"][mode]);
        }
    }

    #[test]
    fn gpu_brush_symmetry_copies_match_the_processor_for_each_brush() {
        let sym = vec![Affine3A::IDENTITY, mirror_x()];
        for (what, tool) in [("draw", Tool::Draw), ("clay", Tool::Clay), ("smooth", Tool::Smooth), ("flatten", Tool::Flatten), ("inflate", Tool::Inflate)] {
            // Near the plane, where the two copies reach one another, and well away from it.
            check(&format!("{what} beside the plane"), tool, sym.clone(), &dabs(Vec3::new(0.1, 0.5, 0.8), 4), None, None);
            check(&format!("{what} away from the plane"), tool, sym.clone(), &dabs(Vec3::new(0.7, 0.5, 0.4), 4), None, None);
        }
        check("grab with symmetry", Tool::Grab, sym, &dabs(Vec3::new(0.15, 0.4, 0.8), 1), None, Some(Vec3::new(0.0, 0.12, 0.1)));
    }

    /// A stroke across the mirror plane: the card keeps what each copy has laid as the processor does (`Stroke::cap_copies`), so its far half doesn't lay over
    /// the near half's mirror image twice and the plane doesn't notch, and Inflate's points are held off the plane.
    #[test]
    fn gpu_brush_a_stroke_across_the_mirror_plane_matches_the_processor() {
        let across: Vec<Dab> = (0..12).map(|i| Dab { centre: Vec3::new(-0.4 + 0.8 * i as f32 / 11.0, 0.3, 0.85).normalize(), radius: 0.2, strength: 0.7, invert: false }).collect();
        for (what, tool) in [("draw", Tool::Draw), ("inflate", Tool::Inflate), ("smooth", Tool::Smooth), ("mask", Tool::Mask)] {
            check(&format!("{what} across the plane"), tool, vec![Affine3A::IDENTITY, mirror_x()], &across, None, None);
        }
        // With more copies than the card keeps sums for, both merge each dab by itself.
        let eight: Vec<Affine3A> = (0..8).map(|i| Affine3A::from_scale(Vec3::new(if i & 1 == 0 { 1.0 } else { -1.0 }, if i & 2 == 0 { 1.0 } else { -1.0 }, if i & 4 == 0 { 1.0 } else { -1.0 }))).collect();
        check("draw across three planes", Tool::Draw, eight, &across, None, None);
    }

    #[test]
    fn gpu_brush_tips_match_the_processor() {
        for (what, tool) in [("draw", Tool::Draw), ("clay", Tool::Clay), ("mask", Tool::Mask)] {
            check(&format!("{what} with a star tip"), tool, vec![], &dabs(Vec3::new(0.5, 0.6, 0.6), 4), Some(Made::Star), None);
            // Grain is lopsided every way, so a copy across the mirror that laid it turned half round would show.
            check(&format!("{what} with a grain tip and a mirror"), tool, vec![Affine3A::IDENTITY, mirror_x()], &dabs(Vec3::new(0.5, 0.6, 0.6), 4), Some(Made::Grain), None);
        }
    }

    #[test]
    fn gpu_brush_leaves_alone_what_the_mask_holds() {
        let _one_at_a_time = GPU.lock().unwrap_or_else(|e| e.into_inner());
        let Some((start, _, gpu)) = both(Tool::Inflate, vec![], &[Dab { centre: Vec3::new(1.0, 0.0, 0.0), radius: 0.4, strength: 1.0, invert: false }; 3], None, None) else { return };
        let mut masked = 0;
        for v in 0..gpu.pos.len() {
            if gpu.mask.get(v) > 0.39 && gpu.mask.get(v) < 0.41 {
                masked += 1;
                // Held at 0.4, a point goes 0.6 of what a free one does, so it moves, but never as far.
                assert!(gpu.pos[v].distance(start.pos[v]) < 0.12 * 0.4 * 3.0 * 0.61 + 1e-4);
            }
        }
        assert!(masked > 100);
    }
}

#[cfg(test)]
mod plain_tests {
    use super::*;
    use crate::brush::Stroke;
    use glam::Affine3A;

    fn dab() -> Dab {
        Dab { centre: Vec3::new(0.0, 1.0, 0.0), radius: 0.2, strength: 0.5, invert: false }
    }

    #[test]
    fn the_brushes_with_a_pass_are_the_ones_listed() {
        let m = SculptMesh::icosphere(3, 1.0);
        for t in [Tool::Draw, Tool::Clay, Tool::Inflate, Tool::Smooth, Tool::Flatten, Tool::Mask, Tool::Grab] {
            assert!(Stroke::begin(t, &m, Before::default()).gpu_ok(), "{t:?}");
        }
        for t in [Tool::Scrape, Tool::Polish, Tool::Pinch, Tool::SnakeHook, Tool::ElasticGrab, Tool::Stamp, Tool::FaceSet, Tool::ClayBuildup] {
            assert!(!Stroke::begin(t, &m, Before::default()).gpu_ok(), "{t:?}");
        }
    }

    #[test]
    fn auto_masks_and_too_many_copies_keep_a_stroke_on_the_processor() {
        let m = SculptMesh::icosphere(3, 1.0);
        let mut s = Stroke::begin(Tool::Draw, &m, Before::default());
        s.auto_mask(crate::automask::Auto { backface: true, ..Default::default() }, &m);
        assert!(!s.gpu_ok());
        let mut s = Stroke::begin(Tool::Draw, &m, Before::default());
        s.symmetry(vec![Affine3A::IDENTITY; MAXC + 1]);
        assert!(!s.gpu_ok());
        s.symmetry(vec![Affine3A::IDENTITY; MAXC]);
        assert!(s.gpu_ok());
    }

    #[test]
    fn a_dab_for_the_card_has_a_copy_for_each_place_it_lands_and_none_for_a_copy_on_top_of_it() {
        let m = SculptMesh::icosphere(3, 1.0);
        let mut s = Stroke::begin(Tool::Draw, &m, Before::default());
        s.symmetry(vec![Affine3A::IDENTITY, Affine3A::from_scale(Vec3::new(-1.0, 1.0, 1.0))]);
        let Job::Dab(far) = s.gpu_dab(Dab { centre: Vec3::new(0.7, 0.7, 0.0), ..dab() }) else { panic!("a dab") };
        assert_eq!(far.copies.len(), 2);
        assert!(far.copies[1].centre.distance(Vec3::new(-0.7, 0.7, 0.0)) < 1e-6);
        // On the plane the mirror lands where the dab does, so it is the same dab and is left out.
        let Job::Dab(on) = s.gpu_dab(dab()) else { panic!("a dab") };
        assert_eq!(on.copies.len(), 1);
    }

    #[test]
    fn a_grab_for_the_card_lists_each_page_under_it_once() {
        let m = SculptMesh::icosphere(6, 1.0);
        let mut s = Stroke::begin(Tool::Grab, &m, Before::default());
        s.symmetry(vec![Affine3A::IDENTITY, Affine3A::from_scale(Vec3::new(-1.0, 1.0, 1.0))]);
        let Some(Job::Grab { copies, pages, .. }) = s.gpu_grab(&m, Dab { centre: Vec3::new(0.6, 0.6, 0.5).normalize(), ..dab() }) else { panic!("a grab") };
        assert_eq!(copies.len(), 2);
        let mut sorted = pages.clone();
        sorted.dedup();
        assert_eq!(sorted, pages, "sorted and without repeats");
        assert!(!pages.is_empty() && pages.iter().all(|&p| (p as usize) < m.pages.len()));
    }

    #[test]
    fn the_triangle_count_a_model_needs_can_be_set() {
        let was = threshold();
        set_threshold(1234);
        assert_eq!(threshold(), 1234);
        set_threshold(was);
    }
}
