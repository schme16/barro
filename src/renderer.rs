//! The 3D view: the mesh drawn offscreen with 4x MSAA into a texture egui shows.
//!
//! The vertex buffer mirrors the mesh's pages. After a stroke only the changed pages are
//! written, merged into runs, so a dab on a million-vertex model sends a few hundred kilobytes,
//! not tens of megabytes. Triangles don't change while sculpting, so the index buffer is written
//! once per model, and again (a slice a frame, into a fresh buffer) when triangles are hidden or
//! shown: the buffer holds only the triangles you can see, so hidden clay costs the card nothing.

use bytemuck::{Pod, Zeroable};
use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use glam::Mat4;

use crate::mesh::{PAGE, SculptMesh};
use crate::view::{Look, MATCAP_SIZE, View, matcap_pixels};

pub mod painted;
pub mod piece;
pub mod quadwire;

const SAMPLES: u32 = 4;
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// 20 bytes: position, and the normal as three snorm16 with a fourth number that holds two bytes: the mask (0 to 255 in the
/// low one) and the face set's palette slot (the high one, 0 for none; see `faceset.rs`).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuVertex {
    pos: [f32; 3],
    nrm: [i16; 4],
}

fn gpu_vertex(p: glam::Vec3, n: glam::Vec3, mask: f32, slot: u8) -> GpuVertex {
    let q = |x: f32| (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
    let meta = (slot as u16) << 8 | (mask.clamp(0.0, 1.0) * 255.0).round() as u16;
    GpuVertex { pos: p.to_array(), nrm: [q(n.x), q(n.y), q(n.z), meta as i16] }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Globals {
    pub view_proj: [[f32; 4]; 4],
    pub view: [[f32; 4]; 4],
    pub clay: [f32; 4],
    pub look: [f32; 4],
    /// Shading mode, matcap layer, wireframe on (see `View::shader_numbers`).
    pub show: [f32; 4],
    /// The voxel grid drawn on the clay while a remesh's size is being set: x is the voxel size (0 is off), y how strongly it shows.
    pub grid: [f32; 4],
    /// x: how strongly the face sets are tinted (0 is off). y: 1 when the tint is a print check's (see `check_tint` in `clay.wgsl`),
    /// z: which of its kinds show, a bit each (`printcheck::SHOW_*`).
    pub sets: [f32; 4],
    /// x: drawn as a ghost (1), y: how much of it shows through.
    pub ghost: [f32; 4],
    /// A pose in hand, which the card applies to the active object's points as it draws them (see `posed` in `clay.wgsl` and `pose.rs`):
    /// the pivot and 1 for on, the move and the angle, the axis, the three columns of the stretch's basis, how much it stretches along
    /// each, and how many points from the first are already in the mesh as they now stand (the rest are posed).
    pub pose_a: [f32; 4],
    pub pose_b: [f32; 4],
    pub pose_c: [f32; 4],
    pub pose_d: [[f32; 4]; 3],
    pub pose_e: [f32; 4],
    pub pose_n: [u32; 4],
    /// A sculpt layer's strength in hand: x how much of each point's offset to add, w on (1); and how many points from the first are in the mesh as they now stand.
    pub layer_a: [f32; 4],
    pub layer_n: [u32; 4],
}

/// A number that differs when the bones do, to tell the frame it needs drawing again (a sum is enough: the matrices change a bit each frame).
fn bones_stamp(m: &[glam::Affine3A]) -> f32 {
    m.iter().map(|a| a.to_cols_array().iter().enumerate().map(|(i, v)| v * (1.0 + i as f32 * 0.37)).sum::<f32>()).sum::<f32>() + m.len() as f32
}

/// The bones of a skeleton pose as the card reads them: for linear blending the matrices, a row a vec4, three rows a bone; for dual quaternion
/// blending the two quaternions, two vec4s a bone.
pub fn bone_floats(m: &[glam::Affine3A], blend: crate::pose::Blend) -> Vec<f32> {
    let mut out = Vec::with_capacity(m.len() * 12);
    if blend == crate::pose::Blend::Dual {
        // Dual quaternions: eight numbers a bone, the turn then half the move times the turn.
        for d in crate::pose::dual_bones(m, blend).iter().take(crate::pose::MAX_BONES) {
            out.extend_from_slice(&[d.r.x, d.r.y, d.r.z, d.r.w, d.d.x, d.d.y, d.d.z, d.d.w]);
        }
        return out;
    }
    for a in m.iter().take(crate::pose::MAX_BONES) {
        let (x, y, z, t) = (a.matrix3.x_axis, a.matrix3.y_axis, a.matrix3.z_axis, a.translation);
        out.extend_from_slice(&[x.x, y.x, z.x, t.x, x.y, y.y, z.y, t.y, x.z, y.z, z.z, t.z]);
    }
    out
}

impl Globals {
    pub fn new(view_proj: Mat4, view: Mat4, clay: [f32; 3], cavity: f32, shown: &View) -> Globals {
        Globals { view_proj: view_proj.to_cols_array_2d(), view: view.to_cols_array_2d(), clay: [clay[0], clay[1], clay[2], 1.0], look: [cavity, 0.6, 0.0, crate::smooth::shader_angle()], show: shown.shader_numbers(), grid: [0.0; 4], sets: [0.0; 4], ghost: [0.0; 4], pose_a: [0.0; 4], pose_b: [0.0; 4], pose_c: [0.0; 4], pose_d: [[0.0; 4]; 3], pose_e: [0.0; 4], pose_n: [0; 4] , layer_a: [0.0; 4], layer_n: [0; 4] }
    }

    /// The same, with this pose in hand on the active object: the first `done` points are in the mesh already, the rest are drawn posed.
    pub fn with_pose(mut self, deform: &crate::pose::Deform, done: u32) -> Globals {
        use crate::pose::Deform;
        let col = |v: glam::Vec3| [v.x, v.y, v.z, 0.0];
        match deform {
            Deform::Rigid(op) => {
                self.pose_a = [op.pivot.x, op.pivot.y, op.pivot.z, 1.0];
                self.pose_b = [op.shift.x, op.shift.y, op.shift.z, op.angle];
                self.pose_c = col(op.axis);
                self.pose_d = [col(op.basis.x_axis), col(op.basis.y_axis), col(op.basis.z_axis)];
                self.pose_e = col(op.stretch);
            }
            // A bend: the pivot, the angle, the bend's axis, the way along the limb, how long the arc is.
            Deform::Bend(b) => {
                self.pose_a = [b.pivot.x, b.pivot.y, b.pivot.z, 2.0];
                self.pose_b = [0.0, 0.0, 0.0, b.angle];
                self.pose_c = col(b.axis);
                self.pose_d = [col(b.limb), [0.0; 4], [0.0; 4]];
                self.pose_e = [b.length, 0.0, 0.0, 0.0];
            }
            Deform::Twist(t) => {
                self.pose_a = [t.pivot.x, t.pivot.y, t.pivot.z, 3.0];
                self.pose_b = [0.0, 0.0, 0.0, t.angle];
                self.pose_c = col(t.axis);
                self.pose_e = [t.length, 0.0, 0.0, 0.0];
            }
            // A skeleton: the bones' matrices follow the points' words in the weights' buffer (`Renderer::pose_weights`); `pose_b.x` says which
            // set of them, so the frame is drawn again when they change.
            // A rest pose is only put into the mesh: the card draws the points it holds, page by page as they are sent.
            Deform::Rest(..) => {}
            Deform::Skin(m, blend) => {
                self.pose_a = [0.0, 0.0, 0.0, 4.0];
                self.pose_b = [bones_stamp(m), if *blend == crate::pose::Blend::Dual { 1.0 } else { 0.0 }, 0.0, 0.0];
            }
        }
        self.pose_n = [done, 0, 0, 0];
        self
    }

    /// The same, with the weight view on: the clay is tinted by the number the pose's buffer holds for each point (one bone's share).
    pub fn with_weight_view(mut self) -> Globals {
        self.pose_a = [0.0, 0.0, 0.0, 5.0];
        self.pose_n = [0; 4];
        self.sets = [1.0, 0.0, 0.0, 0.0];
        self
    }

    /// The same, saying where in the pose's buffer the bones' matrices start (after the points' words).
    pub fn with_bones_at(mut self, words: usize) -> Globals {
        self.pose_n[1] = words as u32;
        self
    }

    /// The same, with no pose in hand (what every object but the active one is drawn with).
    fn without_pose(mut self) -> Globals {
        self.pose_a = [0.0; 4];
        self.layer_a = [0.0; 4];
        self
    }

    /// The same, with a sculpt layer's strength in hand: each point is drawn `delta` of its offset further than the mesh has it (the first `done` points aren't).
    pub fn with_layer(mut self, delta: f32, longest: f32, done: u32) -> Globals {
        self.layer_a = [delta, longest, 0.0, 1.0];
        self.layer_n = [done, 0, 0, 0];
        self
    }

    /// The same, for an object placed by `model`: its points and normals are turned into the scene on the card.
    pub fn placed(mut self, model: Mat4) -> Globals {
        if model != Mat4::IDENTITY {
            self.view_proj = (Mat4::from_cols_array_2d(&self.view_proj) * model).to_cols_array_2d();
            self.view = (Mat4::from_cols_array_2d(&self.view) * model).to_cols_array_2d();
        }
        self
    }

    /// The same, with the face sets tinted (or not).
    pub fn with_sets(mut self, on: bool) -> Globals {
        self.sets = [if on { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0];
        self
    }

    /// The same, with a print check's tint showing the kinds in `bits` (instead of the face sets').
    pub fn with_checks(mut self, bits: u32) -> Globals {
        self.sets = [1.0, 1.0, bits as f32, 0.0];
        self
    }

    /// The same, for an object a print check isn't showing on: its tint is its face sets', as ever.
    fn without_checks(mut self) -> Globals {
        if self.sets[1] > 0.5 {
            self.sets = [0.0; 4];
        }
        self
    }

    /// The same, for a ghosted object: faded and desaturated, and `strength` of it showing.
    pub fn as_ghost(mut self, strength: f32) -> Globals {
        self.ghost = [1.0, strength, 0.0, 0.0];
        self
    }

    /// The same, for the extract's preview: tinted, and `strength` of it showing.
    pub fn as_preview(mut self, strength: f32) -> Globals {
        self.ghost = [2.0, strength, 0.0, 0.0];
        self
    }

    /// The same, with the voxel grid of this size drawn on the surface.
    pub fn with_grid(mut self, size: f32) -> Globals {
        self.grid = [size, 1.0, 0.0, 0.0];
        self
    }
}

struct Targets {
    size: [u32; 2],
    msaa: wgpu::TextureView,
    resolve: wgpu::TextureView,
    /// The picture the view resolves into, kept so the GPU tests can read it back.
    resolve_tex: wgpu::Texture,
    depth: wgpu::TextureView,
    egui_id: egui::TextureId,
}

/// A whole new mesh on its way to the card: its buffers are made up front and filled a slice a frame,
/// then swapped in for the old ones in one go, so a topology change never costs the frame that
/// shows it a 100 MB upload (see `Renderer::pump_stream`).
struct Stream {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    wire_bind: wgpu::BindGroup,
    index_count: u32,
    /// Whether the list is slot for slot (see `Buffers::slot_order`).
    slot_order: bool,
    /// Triangles read from the mesh, visible triangles written, and pages sent.
    tris_done: usize,
    written: usize,
    pages_done: usize,
}

/// A new list of the triangles to draw on its way to the card, for the points that are already there: made when
/// triangles are hidden or shown, and swapped in when whole. The points keep going to the live buffer meanwhile.
struct IndexStream {
    ibuf: wgpu::Buffer,
    wire_bind: wgpu::BindGroup,
    index_count: u32,
    /// Whether the list is slot for slot (see `Buffers::slot_order`).
    slot_order: bool,
    tris_done: usize,
    written: usize,
}

/// The most a frame sends of a new model (indices and vertices together), and how long it may spend at it. A slice goes through
/// `Uploads`, two buffers kept mapped for the life of the window, rather than `Queue::write_buffer`: that one asks the driver for
/// fresh staging memory whenever the last frame's has been let go, and the first 4 MB of fresh memory cost 11 to 17 ms in one write
/// (one frame in the middle of a stream, whatever the slice's size). The whole model of 5.2 million triangles comes over in about thirty frames.
pub const STREAM_BYTES: usize = UPLOAD_BYTES;
const STREAM_MS: f32 = 2.5;
const UPLOAD_BYTES: usize = 4 << 20;

/// Two buffers the window writes into and the card copies from, a frame each in turn. A buffer is mapped for writing when it is free;
/// the slice is written into it, it is unmapped, the copies are submitted, and it is mapped again (the card finishes the copies first, then
/// says so). No memory is asked of the driver after the start.
struct Uploads {
    bufs: Vec<(wgpu::Buffer, std::sync::Arc<std::sync::atomic::AtomicBool>)>,
    batch: Option<Batch>,
}

struct Batch {
    at_buf: usize,
    at: usize,
    enc: wgpu::CommandEncoder,
}

impl Uploads {
    fn new(device: &wgpu::Device) -> Uploads {
        let bufs = (0..2)
            .map(|_| {
                let buf = device.create_buffer(&wgpu::BufferDescriptor { label: Some("uploads"), size: UPLOAD_BYTES as u64, usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: true });
                // Written once now: the first touch of every page of memory the driver mapped costs 10 ms in all, and that is better spent before the window shows than in the middle of a stream.
                if let Ok(mut view) = buf.slice(..).get_mapped_range_mut() {
                    view.copy_from_slice(&vec![0u8; UPLOAD_BYTES]);
                }
                (buf, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)))
            })
            .collect();
        Uploads { bufs, batch: None }
    }

    /// Starts a slice if a buffer is free. False when both are still with the card.
    fn begin(&mut self, device: &wgpu::Device) -> bool {
        if self.batch.is_some() {
            return true;
        }
        let _ = device.poll(wgpu::PollType::Poll);
        let Some(at_buf) = self.bufs.iter().position(|(_, free)| free.load(std::sync::atomic::Ordering::Acquire)) else { return false };
        self.batch = Some(Batch { at_buf, at: 0, enc: device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("upload") }) });
        true
    }

    /// How many bytes are still free in this slice's buffer.
    fn room(&self) -> usize {
        self.batch.as_ref().map_or(0, |b| UPLOAD_BYTES - b.at)
    }

    /// Writes `bytes` into the buffer and has the card copy them to `dst` at `to`. They must fit (`room`).
    fn push(&mut self, bytes: &[u8], dst: &wgpu::Buffer, to: u64) {
        let Some(b) = &mut self.batch else { return };
        let up = &self.bufs[b.at_buf].0;
        if let Ok(mut view) = up.slice(b.at as u64..(b.at + bytes.len()) as u64).get_mapped_range_mut() {
            view.copy_from_slice(bytes);
        }
        b.enc.copy_buffer_to_buffer(up, b.at as u64, dst, to, bytes.len() as u64);
        // A mapped range starts on a multiple of eight.
        b.at = (b.at + bytes.len()).next_multiple_of(8);
    }

    /// Sends the slice: the buffer is unmapped, the copies go to the card, and the buffer is mapped again once the card has done them.
    fn finish(&mut self, queue: &wgpu::Queue) {
        let Some(b) = self.batch.take() else { return };
        let (buf, free) = &self.bufs[b.at_buf];
        buf.unmap();
        queue.submit([b.enc.finish()]);
        free.store(false, std::sync::atomic::Ordering::Release);
        let free = free.clone();
        buf.slice(..).map_async(wgpu::MapMode::Write, move |r| free.store(r.is_ok(), std::sync::atomic::Ordering::Release));
    }
}

/// One object to draw: the active one (`None`) or a parked one by id, solid or as a ghost.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Draw {
    pub id: Option<u64>,
    pub ghost: bool,
    /// Where the object is in the scene (its own space to the scene's), applied by the card, so a moved object costs no upload.
    pub model: Mat4,
}

/// Each draw's globals sit one slot apart in one buffer (the bind group picks the slot with a dynamic offset), so every object
/// carries its own transform through the same pass. The alignment the card asks for is at most 256, and the globals take 352 bytes.
const SLOT: u64 = 512;
/// The most objects one view draws.
const MAX_DRAWS: usize = 128;

/// The bind group the clay is drawn through: the globals, the matcaps, and the weights of a pose in hand (`weights`, or a stand-in).
fn globals_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, globals: &wgpu::Buffer, matcaps: &wgpu::TextureView, sampler: &wgpu::Sampler, weights: &wgpu::Buffer) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("globals"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: slot_binding(globals) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(matcaps) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: weights.as_entire_binding() },
        ],
    })
}

fn slot_binding(buffer: &wgpu::Buffer) -> wgpu::BindingResource<'_> {
    wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer, offset: 0, size: std::num::NonZeroU64::new(std::mem::size_of::<Globals>() as u64) })
}

/// Writes one slot of globals per draw: the view's own, turned by the draw's transform, and faint for a ghost.
fn write_slots(queue: &wgpu::Queue, buffer: &wgpu::Buffer, globals: &Globals, draws: &[Draw]) {
    for (k, d) in draws.iter().take(MAX_DRAWS).enumerate() {
        let mut g = globals.placed(d.model);
        if d.id.is_some() {
            g = g.without_pose();
        }
        if d.ghost {
            g = g.as_ghost(GHOST_ALPHA);
        }
        queue.write_buffer(buffer, k as u64 * SLOT, bytemuck::bytes_of(&g));
    }
}

/// How much of a ghosted object shows through.
pub const GHOST_ALPHA: f32 = 0.34;

/// How much of the extract's preview shows through.
pub const PREVIEW_ALPHA: f32 = 0.62;

/// What one object has on the card: its points, the list of triangles to draw and the wireframe's view of both.
/// The active object's are in `Renderer::cur`, every other object's are parked beside it (see `objects.rs`).
#[derive(Default)]
struct Buffers {
    wire_bind: Option<wgpu::BindGroup>,
    vbuf: Option<wgpu::Buffer>,
    ibuf: Option<wgpu::Buffer>,
    index_count: u32,
    /// Whether the list on the card is the mesh's triangle slots one for one (a hidden one blanked, when the mesh has been given empty
    /// slots to work in), so a slot dynamic topology wrote can be sent to where it sits. Otherwise the hidden ones are left out, and the
    /// list is shorter than the slots.
    slot_order: bool,
    /// A whole new mesh on its way, and a new list of visible triangles on its way.
    stream: Option<Stream>,
    index_stream: Option<IndexStream>,
    /// The painted colour (`colour.rs`), four bytes a point, only for a model that has some; drawn by the coloured pipeline.
    colour: Option<ColourBuf>,
    /// The quads of a model that came from a quad retopology, for the wireframe to leave their diagonals out (`quadwire.rs`).
    quad: Option<quadwire::Flags>,
}

/// A model's colour on the card: the buffer, which of the mesh's colours it holds (`Colour::epoch`), and how many points it has room for.
struct ColourBuf {
    buf: wgpu::Buffer,
    epoch: u32,
    cap: usize,
}

pub struct Renderer {
    /// Painted models (`painted.rs`): the maps and UVs the card holds, and the pipeline that draws them.
    painted: painted::State,
    /// The reference pictures laid on the axis planes (`refquad.rs`), drawn inside the view's pass: those behind the model first, those in front last.
    pub pictures: crate::refquad::RefQuads,
    pipeline: wgpu::RenderPipeline,
    /// The same with each point's painted colour from a second buffer (`Buffers::colour`), for a model that has some.
    colour_pipeline: wgpu::RenderPipeline,
    /// The same look blended over what's behind, for ghosted objects (they don't write depth, so ghosts show through each other).
    ghost_pipeline: wgpu::RenderPipeline,
    /// The extract's preview: a parked mesh (by id), placed like the object it was taken from, drawn last, tinted and see-through and
    /// tested against nothing, so a shell pushed in under the clay shows through it. It has the slot after the last draw's in the globals.
    preview_pipeline: wgpu::RenderPipeline,
    pub preview: Option<(u64, Mat4)>,
    /// The wireframe's pipeline: the same look, drawn from the mesh in storage (see `clay.wgsl`).
    wire_pipeline: wgpu::RenderPipeline,
    wire_layout: wgpu::BindGroupLayout,
    /// The wireframe's third group: which edges are a quad's diagonal (`quadwire.rs`).
    quad: quadwire::State,
    globals: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// What `bind_group` is made of, to make it again with a pose's weights in it.
    layout: wgpu::BindGroupLayout,
    matcaps: wgpu::TextureView,
    sampler: wgpu::Sampler,
    no_weights: wgpu::Buffer,
    /// The pose in hand the card has the weights of: which (`pose::Session::serial`) and the buffer, with the bind group that reads it.
    pose_weights: Option<(u64, wgpu::Buffer)>,
    /// The offsets of the sculpt layer whose strength is being dragged, three numbers a point, in the pose's place.
    layer_offsets: Option<wgpu::Buffer>,
    /// The active object's buffers, and the parked objects' by id.
    cur: Buffers,
    parked: Vec<(u64, Buffers)>,
    targets: Option<Targets>,
    scratch: Vec<GpuVertex>,
    /// The way a new model goes to the card a slice a frame.
    uploads: Uploads,
    /// Triangles gathered for a write.
    gathered: Vec<[u32; 3]>,
    /// Bytes of vertices sent last time `upload_pages` ran.
    pub last_upload: usize,
    /// Bytes of the new list of visible triangles sent last frame.
    pub last_index_upload: usize,
    /// Wait for the card after each draw and time it (the bench turns this on).
    pub time_draws: bool,
    /// How long the last draw took the card, waited for from the window's side, so it swings with
    /// whatever else the machine is doing (when `time_draws` is on).
    pub last_draw_ms: f32,
    /// What the card says the last render pass took, from its own clock; steady however busy the
    /// machine is. Only when `time_draws` is on and the card has timestamp queries.
    pub last_gpu_ms: Option<f32>,
    timer: Option<GpuTimer>,
    /// The corner silhouette's own targets, globals and timer (see `render_corner`).
    corner: Option<Targets>,
    corner_globals: wgpu::Buffer,
    corner_bind: wgpu::BindGroup,
    corner_timer: Option<GpuTimer>,
    /// What the card says the last corner silhouette took, when `time_draws` is on and it has timestamp queries.
    pub last_corner_ms: Option<f32>,
    /// The picture for a saved project's thumbnail on its way back from the card (see `render_thumb`).
    thumb: Option<Thumb>,
}

/// A thumbnail drawn and copied into a buffer the card is mapping for us.
struct Thumb {
    targets: Targets,
    buffer: wgpu::Buffer,
    /// Bytes a row takes in the buffer (rows are padded to the copy alignment).
    row: u32,
    ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// Two timestamps around the render pass, and the buffers that bring them back.
struct GpuTimer {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    /// Milliseconds a timestamp tick is worth.
    tick_ms: f32,
}

impl GpuTimer {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> GpuTimer {
        let set = device.create_query_set(&wgpu::QuerySetDescriptor { label: Some("draw timer"), ty: wgpu::QueryType::Timestamp, count: 2 });
        let buffer = |label, usage| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: 16, usage, mapped_at_creation: false });
        GpuTimer {
            set,
            resolve: buffer("draw timer resolve", wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
            read: buffer("draw timer read", wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST),
            tick_ms: queue.get_timestamp_period() / 1.0e6,
        }
    }

    /// The two timestamps as milliseconds between them, or nothing if the card gave nonsense (a
    /// clock that wrapped or never wrote).
    fn span_ms(begin: u64, end: u64, tick_ms: f32) -> Option<f32> {
        (begin != 0 && end > begin).then(|| (end - begin) as f32 * tick_ms)
    }

    /// Call after the pass was submitted: waits for the card, then reads what it wrote.
    fn read_ms(&self, device: &wgpu::Device) -> Option<f32> {
        let slice = self.read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let ms = match rx.try_recv() {
            Ok(Ok(())) => slice.get_mapped_range().ok().and_then(|data| {
                let t: &[u64] = bytemuck::cast_slice(&data);
                GpuTimer::span_ms(t[0], t[1], self.tick_ms)
            }),
            _ => None,
        };
        self.read.unmap();
        ms
    }
}

impl Renderer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Renderer {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("clay"), source: wgpu::ShaderSource::Wgsl(format!("{}{}", crate::studio::wgsl(), include_str!("shaders/clay.wgsl")).into()) });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: None },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                // How much of a pose in hand each point of the active object gets (read only while a pose is, so a stand-in the size of one number serves otherwise).
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
            ],
        });
        let storage = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let wire_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("wire layout"), entries: &[storage(0), storage(1)] });
        let matcaps = matcap_texture(device, queue);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { label: Some("matcap sampler"), mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, address_mode_u: wgpu::AddressMode::ClampToEdge, address_mode_v: wgpu::AddressMode::ClampToEdge, ..Default::default() });
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: SLOT * (MAX_DRAWS as u64 + 1),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let no_weights = device.create_buffer(&wgpu::BufferDescriptor { label: Some("no pose"), size: 16, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: false });
        let bind_group = globals_group(device, &layout, &globals, &matcaps, &sampler, &no_weights);
        let corner_globals = device.create_buffer(&wgpu::BufferDescriptor { label: Some("corner globals"), size: SLOT * MAX_DRAWS as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let corner_bind = globals_group(device, &layout, &corner_globals, &matcaps, &sampler, &no_weights);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("clay layout"), bind_group_layouts: &[Some(&layout)], ..Default::default() });
        let quad = quadwire::State::new(device);
        let wire_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("wire layout"), bind_group_layouts: &[Some(&layout), Some(&wire_layout), Some(&quad.layout)], ..Default::default() });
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
                    // The last two read the same bytes: the normal as it is, and the fourth number again as the mask and the set (see `GpuVertex`).
                    attributes: &[
                        wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 },
                        wgpu::VertexAttribute { format: wgpu::VertexFormat::Snorm16x4, offset: 12, shader_location: 1 },
                        wgpu::VertexAttribute { format: wgpu::VertexFormat::Uint16x2, offset: 16, shader_location: 2 },
                    ],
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
        // The same again with the painted colour as a second buffer, four bytes a point.
        let colour_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("clay coloured"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_colour"),
                compilation_options: Default::default(),
                buffers: &[
                    Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<GpuVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &[
                            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 },
                            wgpu::VertexAttribute { format: wgpu::VertexFormat::Snorm16x4, offset: 12, shader_location: 1 },
                            wgpu::VertexAttribute { format: wgpu::VertexFormat::Uint16x2, offset: 16, shader_location: 2 },
                        ],
                    }),
                    Some(wgpu::VertexBufferLayout { array_stride: 4, step_mode: wgpu::VertexStepMode::Vertex, attributes: &[wgpu::VertexAttribute { format: wgpu::VertexFormat::Unorm8x4, offset: 0, shader_location: 3 }] }),
                ],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: COLOR_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH_FORMAT, depth_write_enabled: Some(true), depth_compare: Some(wgpu::CompareFunction::Less), stencil: Default::default(), bias: Default::default() }),
            multisample: wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
            multiview_mask: None,
            cache: None,
        });
        // The same shader, blended, and not writing depth: a ghost is seen through, and what's behind it is still drawn. The preview is the
        // same again but tested against nothing, so a shell pushed in under the clay shows through it.
        let make_ghost = |label: &'static str, compare: wgpu::CompareFunction| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<GpuVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 },
                        wgpu::VertexAttribute { format: wgpu::VertexFormat::Snorm16x4, offset: 12, shader_location: 1 },
                        wgpu::VertexAttribute { format: wgpu::VertexFormat::Uint16x2, offset: 16, shader_location: 2 },
                    ],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: COLOR_FORMAT,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::SrcAlpha, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
                        alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH_FORMAT, depth_write_enabled: Some(false), depth_compare: Some(compare), stencil: Default::default(), bias: Default::default() }),
            multisample: wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
            multiview_mask: None,
            cache: None,
        });
        let ghost_pipeline = make_ghost("clay ghost", wgpu::CompareFunction::Less);
        let preview_pipeline = make_ghost("clay preview", wgpu::CompareFunction::Always);
        let wire_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("clay wire"),
            layout: Some(&wire_pipeline_layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_wire"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_wire"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: COLOR_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH_FORMAT, depth_write_enabled: Some(true), depth_compare: Some(wgpu::CompareFunction::Less), stencil: Default::default(), bias: Default::default() }),
            multisample: wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
            multiview_mask: None,
            cache: None,
        });
        Renderer { painted: painted::State::new(device, &shader, &layout, &wire_layout), pictures: crate::refquad::RefQuads::new(device, SAMPLES), pipeline, colour_pipeline, ghost_pipeline, preview_pipeline, preview: None, wire_pipeline, wire_layout, quad, globals, bind_group, layout, matcaps, sampler, no_weights, pose_weights: None, layer_offsets: None, cur: Buffers::default(), parked: Vec::new(), targets: None, scratch: Vec::new(), uploads: Uploads::new(device), gathered: Vec::new(), last_upload: 0, last_index_upload: 0, time_draws: false, last_draw_ms: 0.0, last_gpu_ms: None, timer: device.features().contains(wgpu::Features::TIMESTAMP_QUERY).then(|| GpuTimer::new(device, queue)), corner: None, corner_globals, corner_bind, corner_timer: device.features().contains(wgpu::Features::TIMESTAMP_QUERY).then(|| GpuTimer::new(device, queue)), last_corner_ms: None, thumb: None }
    }

    /// Fresh buffers for a mesh, and the bind group the wireframe reads them through. Nothing is sent yet.
    fn make_buffers(&self, device: &wgpu::Device, mesh: &SculptMesh) -> (wgpu::Buffer, wgpu::Buffer, wgpu::BindGroup) {
        let make = |label: &str, size: u64, usage: wgpu::BufferUsages| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let vbuf = make("vertices", (mesh.pos.len() * std::mem::size_of::<GpuVertex>()) as u64, wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let ibuf = self.make_indices(device, mesh);
        let wire_bind = self.wire_bind_for(device, &vbuf, &ibuf);
        (vbuf, ibuf, wire_bind)
    }

    /// A buffer for the triangles of the mesh that aren't hidden (room for one at least, so it can always be bound).
    fn make_indices(&self, device: &wgpu::Device, mesh: &SculptMesh) -> wgpu::Buffer {
        let tris = drawn_tris(mesh).max(1);
        device.create_buffer(&wgpu::BufferDescriptor { label: Some("indices"), size: (tris * 12) as u64, usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false })
    }

    fn wire_bind_for(&self, device: &wgpu::Device, vbuf: &wgpu::Buffer, ibuf: &wgpu::Buffer) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("wire mesh"),
            layout: &self.wire_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: vbuf.as_entire_binding() }, wgpu::BindGroupEntry { binding: 1, resource: ibuf.as_entire_binding() }],
        })
    }

    /// A new model: fresh buffers for all of it, sent at once. (A mesh that replaces one on screen goes through `begin_stream`.)
    pub fn set_mesh(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mesh: &SculptMesh) {
        let (vbuf, ibuf, wire_bind) = self.make_buffers(device, mesh);
        self.gathered.clear();
        gather(mesh, 0, usize::MAX, &mut self.gathered);
        queue.write_buffer(&ibuf, 0, bytemuck::cast_slice(&self.gathered));
        self.cur.index_count = self.gathered.len() as u32 * 3;
        self.cur.slot_order = slot_order(mesh);
        self.cur.wire_bind = Some(wire_bind);
        self.cur.vbuf = Some(vbuf);
        self.cur.ibuf = Some(ibuf);
        self.cur.stream = None;
        self.cur.index_stream = None;
        let all: Vec<usize> = (0..mesh.pages.len()).collect();
        self.upload_pages(queue, mesh, &all);
        self.cur.colour = None;
        self.sync_colour(device, queue, mesh, &[]);
    }

    /// Brings the painted colour on the card up to the mesh's: dropped when there is none, sent whole when it is a new colour (or the card's has
    /// no room), and otherwise only these pages (sorted). Nothing while a new mesh is on its way, since the buffers drawn are still the old one's
    /// (it is sent when that is whole).
    pub fn sync_colour(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mesh: &SculptMesh, pages: &[usize]) {
        if self.cur.stream.is_some() {
            return;
        }
        if mesh.colour.is_empty() {
            self.cur.colour = None;
            return;
        }
        let words = mesh.colour.values();
        // Room for every point the vertex buffer has room for, so the index list can never reach past the colour's end.
        let room = self.cur.vbuf.as_ref().map_or(0, |v| v.size() as usize / std::mem::size_of::<GpuVertex>()).max(words.len());
        let whole = self.cur.colour.as_ref().is_none_or(|c| c.epoch != mesh.colour.epoch() || c.cap < room);
        if whole {
            let buf = device.create_buffer(&wgpu::BufferDescriptor { label: Some("colour"), size: (room.max(4) * 4) as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            queue.write_buffer(&buf, 0, bytemuck::cast_slice(words));
            self.last_upload += words.len() * 4;
            self.cur.colour = Some(ColourBuf { buf, epoch: mesh.colour.epoch(), cap: room });
            return;
        }
        let c = self.cur.colour.as_ref().unwrap();
        let mut i = 0;
        while i < pages.len() {
            let mut j = i + 1;
            while j < pages.len() && pages[j] == pages[j - 1] + 1 {
                j += 1;
            }
            let (start, end) = (pages[i] * PAGE, ((pages[j - 1] + 1) * PAGE).min(words.len()));
            if start < end {
                queue.write_buffer(&c.buf, (start * 4) as u64, bytemuck::cast_slice(&words[start..end]));
                self.last_upload += (end - start) * 4;
            }
            i = j;
        }
    }

    fn buffers(&self, id: Option<u64>) -> Option<&Buffers> {
        match id {
            None => Some(&self.cur),
            Some(id) => self.parked.iter().find(|(i, _)| *i == id).map(|(_, b)| b),
        }
    }

    /// Makes the object with id `next` the active one on the card, parking the one that was (`prev`) under its id.
    /// A parked object with no buffers yet leaves the active slot empty, which `has_mesh` says.
    pub fn switch(&mut self, prev: u64, next: u64) {
        let old = std::mem::take(&mut self.cur);
        self.parked.retain(|(i, _)| *i != prev);
        self.parked.push((prev, old));
        if let Some(at) = self.parked.iter().position(|(i, _)| *i == next) {
            self.cur = self.parked.swap_remove(at).1;
        }
    }

    /// Whether the card has buffers for this parked object (or is getting them).
    pub fn knows(&self, id: u64) -> bool {
        self.parked.iter().any(|(i, _)| *i == id)
    }

    /// A new scene: every parked object's buffers go.
    pub fn clear_parked(&mut self) {
        self.parked.clear();
    }

    /// Lets go of a deleted object's buffers (the active object's are `forget_active`).
    pub fn forget(&mut self, id: u64) {
        self.parked.retain(|(i, _)| *i != id);
    }

    /// A parked object's mesh goes to the card whole, at once (for a small one).
    pub fn park_mesh(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, id: u64, mesh: &SculptMesh) {
        let active = std::mem::take(&mut self.cur);
        self.set_mesh(device, queue, mesh);
        let made = std::mem::replace(&mut self.cur, active);
        self.parked.retain(|(i, _)| *i != id);
        self.parked.push((id, made));
    }

    /// A parked object's mesh starts coming over a slice a frame (`pump_parked`); it shows once it's whole.
    pub fn park_stream(&mut self, device: &wgpu::Device, id: u64, mesh: &SculptMesh) {
        let active = std::mem::take(&mut self.cur);
        self.begin_stream(device, mesh);
        let made = std::mem::replace(&mut self.cur, active);
        self.parked.retain(|(i, _)| *i != id);
        self.parked.push((id, made));
    }

    /// The same, for an object that is sent again and again (the extract's preview, which two ids take turns in): the id's buffers from the
    /// last time are used again when they are big enough, and new ones are made with a fifth to spare when they aren't, so a stream of
    /// builds that vary a little in size asks the driver for memory (and gives it back, which a frame waits for) only the first time.
    pub fn park_stream_again(&mut self, device: &wgpu::Device, id: u64, mesh: &SculptMesh) {
        let (need_v, need_i) = ((mesh.pos.len() * std::mem::size_of::<GpuVertex>()) as u64, (drawn_tris(mesh).max(1) * 12) as u64);
        let at = self.parked.iter().position(|(i, b)| *i == id && b.stream.is_none() && b.vbuf.as_ref().is_some_and(|v| v.size() >= need_v) && b.ibuf.as_ref().is_some_and(|x| x.size() >= need_i) && b.wire_bind.is_some());
        let Some(at) = at else {
            // Not there, or too small: made afresh, with room.
            let room = |n: u64| (n + n / 5).next_multiple_of(256);
            let make = |label: &str, size: u64, usage: wgpu::BufferUsages| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            let vbuf = make("vertices", room(need_v), wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
            let ibuf = make("indices", room(need_i), wgpu::BufferUsages::INDEX | wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
            let wire_bind = self.wire_bind_for(device, &vbuf, &ibuf);
            let stream = Stream { vbuf, ibuf, wire_bind, index_count: drawn_tris(mesh) as u32 * 3, slot_order: slot_order(mesh), tris_done: 0, written: 0, pages_done: 0 };
            self.parked.retain(|(i, _)| *i != id);
            self.parked.push((id, Buffers { stream: Some(stream), ..Buffers::default() }));
            return;
        };
        let b = &mut self.parked[at].1;
        let stream = Stream { vbuf: b.vbuf.take().unwrap(), ibuf: b.ibuf.take().unwrap(), wire_bind: b.wire_bind.take().unwrap(), index_count: drawn_tris(mesh) as u32 * 3, slot_order: slot_order(mesh), tris_done: 0, written: 0, pages_done: 0 };
        b.index_stream = None;
        b.stream = Some(stream);
    }

    /// Whether this parked object is still being sent.
    pub fn parked_streaming(&self, id: u64) -> bool {
        self.parked.iter().any(|(i, b)| *i == id && b.stream.is_some())
    }

    /// Sends the next `budget` bytes of a parked object's mesh. True when it's whole (or wasn't being sent).
    pub fn pump_parked(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, id: u64, mesh: &SculptMesh, budget: usize) -> bool {
        let Some(at) = self.parked.iter().position(|(i, _)| *i == id) else { return true };
        std::mem::swap(&mut self.cur, &mut self.parked[at].1);
        let done = self.pump_stream(device, queue, mesh, budget);
        std::mem::swap(&mut self.cur, &mut self.parked[at].1);
        done
    }

    /// The points as the card holds them, for the brushes that work there (`gpubrush.rs`); none while a new mesh is on its way.
    pub fn vertex_buffer(&self) -> Option<&wgpu::Buffer> {
        if self.cur.stream.is_some() { None } else { self.cur.vbuf.as_ref() }
    }

    /// Whether there's a model on the card to keep showing while a new one comes over.
    pub fn has_mesh(&self) -> bool {
        self.cur.vbuf.is_some()
    }

    /// Starts sending a mesh that replaces the one on screen: its buffers are made now and filled by
    /// `pump_stream` a slice a frame. The old model stays drawn until the new one is whole.
    pub fn begin_stream(&mut self, device: &wgpu::Device, mesh: &SculptMesh) {
        let (vbuf, ibuf, wire_bind) = self.make_buffers(device, mesh);
        self.cur.stream = Some(Stream { vbuf, ibuf, wire_bind, index_count: drawn_tris(mesh) as u32 * 3, slot_order: slot_order(mesh), tris_done: 0, written: 0, pages_done: 0 });
        self.cur.index_stream = None;
    }

    /// Triangles were hidden or shown: starts a new list of the ones to draw, sent by `pump_indices` while the old list
    /// stays on screen. A list still on its way is dropped for the new one.
    pub fn begin_indices(&mut self, device: &wgpu::Device, mesh: &SculptMesh) {
        let (Some(vbuf), None) = (&self.cur.vbuf, &self.cur.stream) else { return };
        let ibuf = self.make_indices(device, mesh);
        let wire_bind = self.wire_bind_for(device, vbuf, &ibuf);
        self.cur.index_stream = Some(IndexStream { ibuf, wire_bind, index_count: drawn_tris(mesh) as u32 * 3, slot_order: slot_order(mesh), tris_done: 0, written: 0 });
    }

    pub fn indexing(&self) -> bool {
        self.cur.index_stream.is_some()
    }

    /// Sends the next slice of the new list (at most `budget` bytes), and once it's whole swaps it in. True when that happened (or none was on its way).
    pub fn pump_indices(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mesh: &SculptMesh, budget: usize) -> bool {
        let Some(s) = &mut self.cur.index_stream else { return true };
        self.last_index_upload = 0;
        if s.tris_done < mesh.tris.len() && self.uploads.begin(device) {
            let want = budget.min(self.uploads.room());
            self.gathered.clear();
            s.tris_done = gather(mesh, s.tris_done, (want / 12).max(1), &mut self.gathered);
            if !self.gathered.is_empty() {
                self.uploads.push(bytemuck::cast_slice(&self.gathered), &s.ibuf, (s.written * 12) as u64);
                s.written += self.gathered.len();
                self.last_index_upload = self.gathered.len() * 12;
            }
            self.uploads.finish(queue);
        }
        if s.tris_done < mesh.tris.len() {
            return false;
        }
        let s = self.cur.index_stream.take().unwrap();
        self.cur.ibuf = Some(s.ibuf);
        self.cur.wire_bind = Some(s.wire_bind);
        self.cur.index_count = s.index_count;
        self.cur.slot_order = s.slot_order;
        self.cur.colour = None;
        self.sync_colour(device, queue, mesh, &[]);
        true
    }

    /// Draws nothing until the model that is being streamed is whole (a different model is coming, so the old one would be wrong to keep showing).
    pub fn hide(&mut self) {
        self.cur.index_count = 0;
    }

    /// Whether a draw makes the window wait for the card (the bench times it that way).
    pub fn timing_draws(&self) -> bool {
        self.time_draws
    }

    pub fn streaming(&self) -> bool {
        self.cur.stream.is_some()
    }

    /// Sends the next slice of the mesh that `begin_stream` started on (at most `budget` bytes and `STREAM_MS` milliseconds, but always
    /// a piece of it if a buffer is free), and once it's all there makes it the one on screen. True when that happened (or nothing was streaming).
    pub fn pump_stream(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mesh: &SculptMesh, budget: usize) -> bool {
        let Some(s) = &mut self.cur.stream else { return true };
        self.last_upload = 0;
        let started = std::time::Instant::now();
        if (s.tris_done < mesh.tris.len() || s.pages_done < mesh.pages.len()) && self.uploads.begin(device) {
            let limit = budget.min(self.uploads.room());
            if s.tris_done < mesh.tris.len() {
                self.gathered.clear();
                s.tris_done = gather(mesh, s.tris_done, (limit / 12).max(1), &mut self.gathered);
                if !self.gathered.is_empty() {
                    self.uploads.push(bytemuck::cast_slice(&self.gathered), &s.ibuf, (s.written * 12) as u64);
                    s.written += self.gathered.len();
                    self.last_upload += self.gathered.len() * 12;
                }
            }
            let page_bytes = PAGE * std::mem::size_of::<GpuVertex>();
            // The vertices are put together a few pages at a time, so a slow frame stops at the time it was given.
            while s.tris_done >= mesh.tris.len() && s.pages_done < mesh.pages.len() && self.uploads.room() >= page_bytes + 8 && self.last_upload + page_bytes <= limit.max(page_bytes) && (self.last_upload == 0 || started.elapsed().as_secs_f32() * 1000.0 < STREAM_MS) {
                let pages = ((limit - self.last_upload).min(self.uploads.room()) / page_bytes).clamp(1, 256).min(mesh.pages.len() - s.pages_done);
                let start = s.pages_done * PAGE;
                let end = ((s.pages_done + pages) * PAGE).min(mesh.pos.len());
                let lim = crate::smooth::Limits::now();
                let make = |v: usize| gpu_vertex(mesh.pos[v], mesh.shading_normal(v, lim), mesh.mask.get(v), mesh.tint_slot(v));
                if end - start >= 32 * PAGE {
                    // A big piece is made up on every core, a page a piece.
                    use rayon::prelude::*;
                    self.scratch.resize(end - start, GpuVertex::zeroed());
                    self.scratch.par_chunks_mut(PAGE).enumerate().for_each(|(k, chunk)| {
                        for (j, out) in chunk.iter_mut().enumerate() {
                            *out = make(start + k * PAGE + j);
                        }
                    });
                } else {
                    self.scratch.clear();
                    self.scratch.extend((start..end).map(make));
                }
                let bytes: &[u8] = bytemuck::cast_slice(&self.scratch);
                self.uploads.push(bytes, &s.vbuf, (start * std::mem::size_of::<GpuVertex>()) as u64);
                s.pages_done += pages;
                self.last_upload += bytes.len();
            }
            self.uploads.finish(queue);
        }
        if s.tris_done < mesh.tris.len() || s.pages_done < mesh.pages.len() {
            return false;
        }
        let s = self.cur.stream.take().unwrap();
        self.cur.vbuf = Some(s.vbuf);
        self.cur.ibuf = Some(s.ibuf);
        self.cur.wire_bind = Some(s.wire_bind);
        self.cur.index_count = s.index_count;
        self.cur.slot_order = s.slot_order;
        // The colour goes with it, as with `set_mesh`: without this a project opened, a level stepped to or a remesh undone drew no paint.
        self.cur.colour = None;
        self.sync_colour(device, queue, mesh, &[]);
        true
    }

    /// Room on the card for a mesh that grew (dynamic topology added pages of vertices or triangles). The buffers are made again with a
    /// quarter to spare and the old ones copied across on the card's side, so a stroke that adds detail never sends the whole model. A
    /// new list of triangles on its way (a hide or show just now) gets room too, as the list on screen does.
    pub fn make_room(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mesh: &SculptMesh) {
        let (Some(vbuf), Some(ibuf), None) = (&self.cur.vbuf, &self.cur.ibuf, &self.cur.stream) else { return };
        let vsize = std::mem::size_of::<GpuVertex>() as u64;
        let vcap = vbuf.size() / vsize;
        let spare = |n: usize, cap: u64, unit: usize| if n as u64 > cap { (n + n / 4).next_multiple_of(unit) as u64 } else { cap };
        let vcap2 = spare(mesh.pos.len(), vcap, PAGE);
        let tri_room = |buf: &wgpu::Buffer, in_order: bool| -> Option<u64> {
            let cap = buf.size() / 12;
            (in_order && mesh.tris.len() as u64 > cap).then(|| spare(mesh.tris.len(), cap, crate::mesh::TRI_PAGE))
        };
        let (live_cap, stream_cap) = (tri_room(ibuf, self.cur.slot_order), self.cur.index_stream.as_ref().and_then(|s| tri_room(&s.ibuf, s.slot_order)));
        if vcap2 == vcap && live_cap.is_none() && stream_cap.is_none() {
            return;
        }
        let make = |label: &str, size: u64, usage: wgpu::BufferUsages| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage: usage | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("room") });
        let new_v = (vcap2 > vcap).then(|| {
            let b = make("vertices", vcap2 * vsize, wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE);
            enc.copy_buffer_to_buffer(vbuf, 0, &b, 0, vbuf.size());
            b
        });
        let mut grown = |old: &wgpu::Buffer, cap: Option<u64>| {
            cap.map(|cap| {
                let b = make("indices", cap * 12, wgpu::BufferUsages::INDEX | wgpu::BufferUsages::STORAGE);
                enc.copy_buffer_to_buffer(old, 0, &b, 0, old.size());
                b
            })
        };
        let new_i = grown(ibuf, live_cap);
        let new_si = self.cur.index_stream.as_ref().and_then(|s| grown(&s.ibuf, stream_cap));
        queue.submit([enc.finish()]);
        if let Some(b) = new_v {
            self.cur.vbuf = Some(b);
        }
        if let Some(b) = new_i {
            self.cur.ibuf = Some(b);
        }
        self.cur.wire_bind = Some(self.wire_bind_for(device, self.cur.vbuf.as_ref().unwrap(), self.cur.ibuf.as_ref().unwrap()));
        if let Some(mut s) = self.cur.index_stream.take() {
            if let Some(b) = new_si {
                s.ibuf = b;
            }
            s.wire_bind = self.wire_bind_for(device, self.cur.vbuf.as_ref().unwrap(), &s.ibuf);
            self.cur.index_stream = Some(s);
        }
    }

    /// Sends the triangle slots dynamic topology wrote (any order, repeats allowed) to where they sit in the list of triangles, when that
    /// is the mesh's slots one for one: the list on screen, and a new one on its way for the part it has sent already (the rest is sent
    /// as it comes to it). A hidden slot goes as a blank one.
    pub fn upload_tris(&mut self, queue: &wgpu::Queue, mesh: &SculptMesh, slots: &mut Vec<u32>) {
        if slots.is_empty() || self.cur.stream.is_some() {
            return;
        }
        slots.sort_unstable();
        slots.dedup();
        let hidden = mesh.hide.any();
        let mut sent = 0;
        let mut send = |buf: &wgpu::Buffer, upto: usize, scratch: &mut Vec<[u32; 3]>| {
            // Slots close together go as one write, the few between them with them.
            const GAP: u32 = 32;
            let slots = &slots[..slots.partition_point(|&s| (s as usize) < upto)];
            let mut i = 0;
            while i < slots.len() {
                let mut j = i;
                while j + 1 < slots.len() && slots[j + 1] - slots[j] <= GAP {
                    j += 1;
                }
                let (a, b) = (slots[i] as usize, slots[j] as usize + 1);
                scratch.clear();
                scratch.extend((a..b).map(|t| if hidden && mesh.hide.tri(t) { [0, 0, 0] } else { mesh.tris[t] }));
                let bytes: &[u8] = bytemuck::cast_slice(scratch);
                queue.write_buffer(buf, (a * 12) as u64, bytes);
                sent += bytes.len();
                i = j + 1;
            }
        };
        let mut scratch = std::mem::take(&mut self.gathered);
        if let (true, Some(ibuf)) = (self.cur.slot_order, &self.cur.ibuf) {
            send(ibuf, usize::MAX, &mut scratch);
            self.cur.index_count = mesh.tris.len() as u32 * 3;
        }
        if let Some(s) = self.cur.index_stream.as_mut().filter(|s| s.slot_order) {
            send(&s.ibuf, s.tris_done, &mut scratch);
            s.index_count = mesh.tris.len() as u32 * 3;
        }
        self.gathered = scratch;
        self.last_upload += sent;
    }

    /// Sends these pages (sorted) of the mesh, joined into runs of neighbouring pages.
    pub fn upload_pages(&mut self, queue: &wgpu::Queue, mesh: &SculptMesh, pages: &[usize]) {
        let Some(vbuf) = &self.cur.vbuf else { return };
        self.last_upload = 0;
        let lim = crate::smooth::Limits::now();
        let make = |v: usize| gpu_vertex(mesh.pos[v], mesh.shading_normal(v, lim), mesh.mask.get(v), mesh.tint_slot(v));
        // A lot of pages (an undo of a stroke with millions of points, whose pages lie all over the model) are made up on every core, a page a
        // piece, before any goes over: the runs of neighbours are mostly a page or two, so splitting by run left it all on one core (190 ms at 21 million triangles).
        let all = pages.len() >= 16;
        if all {
            use rayon::prelude::*;
            self.scratch.resize(pages.len() * PAGE, GpuVertex::zeroed());
            self.scratch.par_chunks_mut(PAGE).zip(pages.par_iter()).for_each(|(chunk, &page)| {
                let start = page * PAGE;
                for (j, out) in chunk.iter_mut().enumerate().take(mesh.pos.len().saturating_sub(start)) {
                    *out = make(start + j);
                }
            });
        }
        let mut i = 0;
        while i < pages.len() {
            let mut j = i + 1;
            while j < pages.len() && pages[j] == pages[j - 1] + 1 {
                j += 1;
            }
            let start = pages[i] * PAGE;
            let end = ((pages[j - 1] + 1) * PAGE).min(mesh.pos.len());
            let bytes: &[u8] = if all {
                bytemuck::cast_slice(&self.scratch[i * PAGE..i * PAGE + (end - start)])
            } else {
                self.scratch.clear();
                self.scratch.extend((start..end).map(make));
                bytemuck::cast_slice(&self.scratch)
            };
            queue.write_buffer(vbuf, (start * std::mem::size_of::<GpuVertex>()) as u64, bytes);
            self.last_upload += bytes.len();
            i = j;
        }
    }

    /// A layer's strength is about to be dragged: a buffer of a packed word a point (the offsets, zero until written) takes the pose's place on the card.
    pub fn layer_begin(&mut self, device: &wgpu::Device, verts: usize) {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: Some("layer offsets"), size: (verts * 4).max(16) as u64, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        self.bind_group = globals_group(device, &self.layout, &self.globals, &self.matcaps, &self.sampler, &buffer);
        self.layer_offsets = Some(buffer);
    }

    /// Writes the offsets of the points from `first` on (a packed word each).
    pub fn layer_write(&mut self, queue: &wgpu::Queue, first: usize, offsets: &[u32]) -> usize {
        let Some(b) = &self.layer_offsets else { return 0 };
        queue.write_buffer(b, (first * 4) as u64, bytemuck::cast_slice(offsets));
        offsets.len() * 4
    }

    /// The layer is let go of: the card's copy goes.
    pub fn layer_end(&mut self, device: &wgpu::Device) {
        if self.layer_offsets.take().is_some() {
            self.bind_group = globals_group(device, &self.layout, &self.globals, &self.matcaps, &self.sampler, &self.no_weights);
        }
    }

    pub fn layer_held(&self) -> bool {
        self.layer_offsets.is_some()
    }

    /// Changes some of the numbers the card holds for the weight view (the brush's pages): `first` is the number of the first point.
    pub fn patch_pose_weights(&mut self, queue: &wgpu::Queue, first: usize, data: &[f32]) -> usize {
        match &self.pose_weights {
            Some((_, b)) => {
                queue.write_buffer(b, first as u64 * 4, bytemuck::cast_slice(data));
                data.len() * 4
            }
            None => 0,
        }
    }

    /// Sends how much of the pose in hand each point gets (one number a point, in the mesh's order), once for each pose (`serial`); `None`
    /// when no pose is in hand, which lets the card's copy go. Returns the bytes sent.
    pub fn pose_weights(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, held: Option<(u64, &[f32])>, bones: &[f32]) -> usize {
        let Some((serial, weights)) = held else {
            if self.pose_weights.take().is_some() {
                self.bind_group = globals_group(device, &self.layout, &self.globals, &self.matcaps, &self.sampler, &self.no_weights);
            }
            return 0;
        };
        if self.pose_weights.as_ref().is_some_and(|(s, _)| *s == serial) {
            // The same pose again: only a skeleton's bones, after the points' words, change from frame to frame.
            if !bones.is_empty()
                && let Some((_, b)) = &self.pose_weights
            {
                queue.write_buffer(b, weights.len() as u64 * 4, bytemuck::cast_slice(bones));
            }
            return bones.len() * 4;
        }
        let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: Some("pose weights"), size: ((weights.len() + crate::pose::MAX_BONES * 12) * 4).max(16) as u64, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(weights));
        if !bones.is_empty() {
            queue.write_buffer(&buffer, weights.len() as u64 * 4, bytemuck::cast_slice(bones));
        }
        self.bind_group = globals_group(device, &self.layout, &self.globals, &self.matcaps, &self.sampler, &buffer);
        self.pose_weights = Some((serial, buffer));
        weights.len() * 4
    }

    fn ensure_targets(&mut self, rs: &RenderState, size: [u32; 2]) {
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        self.targets = Some(make_targets(rs, size, self.targets.as_ref().map(|t| t.egui_id)));
    }

    /// What the view last drew, as RGBA bytes row by row (for the GPU tests).
    #[cfg(test)]
    pub fn read_view(&self, rs: &RenderState) -> Vec<u8> {
        let t = self.targets.as_ref().expect("nothing drawn yet");
        let [w, h] = t.size;
        let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buf = rs.device.create_buffer(&wgpu::BufferDescriptor { label: Some("read view"), size: (row * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut enc = rs.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            t.resolve_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        rs.queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        let _ = rs.device.poll(wgpu::PollType::wait_indefinitely());
        let data = buf.slice(..).get_mapped_range().expect("the picture maps");
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            out.extend_from_slice(&data[(y * row) as usize..(y * row + w * 4) as usize]);
        }
        out
    }

    /// The texture the view was last drawn into.
    pub fn texture_id(&self) -> Option<egui::TextureId> {
        self.targets.as_ref().map(|t| t.egui_id)
    }

    /// Draws the view at `size` pixels and returns the texture egui shows it with.
    pub fn render(&mut self, rs: &RenderState, size: [u32; 2], globals: &Globals, background: [f64; 3], wire: bool, draws: &[Draw]) -> egui::TextureId {
        let size = [size[0].max(1), size[1].max(1)];
        self.ensure_targets(rs, size);
        let t = self.targets.as_ref().unwrap();
        // The globals of each draw (and the preview's) go through the upload buffers when one is free, not `Queue::write_buffer`: that one
        // asks the driver for fresh staging memory whenever the last frame's has been let go, and a frame drawn after a quiet moment (the
        // first with a new preview over it) waited 4 to 7 ms for it.
        let mut entries: Vec<(u64, Globals)> = draws
            .iter()
            .take(MAX_DRAWS)
            .enumerate()
            .map(|(k, d)| {
                let g = globals.placed(d.model);
                // A print check is on the object in hand, and the others show what they always do.
                let g = if d.id.is_some() { g.without_checks() } else { g };
                (k as u64 * SLOT, if d.ghost { g.as_ghost(GHOST_ALPHA) } else { g })
            })
            .collect();
        if let Some((_, model)) = self.preview {
            entries.push((MAX_DRAWS as u64 * SLOT, globals.placed(model).as_preview(PREVIEW_ALPHA)));
        }
        let size = std::mem::size_of::<Globals>().next_multiple_of(8);
        if self.uploads.begin(&rs.device) && self.uploads.room() >= entries.len() * size {
            for (at, g) in &entries {
                self.uploads.push(bytemuck::bytes_of(g), &self.globals, *at);
            }
            self.uploads.finish(&rs.queue);
        } else {
            for (at, g) in &entries {
                rs.queue.write_buffer(&self.globals, *at, bytemuck::bytes_of(g));
            }
        }
        let started = std::time::Instant::now();
        let painted_look = globals.show[3] > 0.5;
        let timer = self.timer.as_ref().filter(|_| self.time_draws);
        let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("view") });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clay"),
                timestamp_writes: timer.map(|t| wgpu::RenderPassTimestampWrites { query_set: &t.set, beginning_of_pass_write_index: Some(0), end_of_pass_write_index: Some(1) }),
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
            self.pictures.draw(&mut pass, false);
            for (k, d) in draws.iter().take(MAX_DRAWS).enumerate() {
                let Some(b) = self.buffers(d.id) else { continue };
                let (Some(v), Some(i)) = (&b.vbuf, &b.ibuf) else { continue };
                let at = [(k as u64 * SLOT) as u32];
                if d.ghost {
                    pass.set_pipeline(&self.ghost_pipeline);
                    pass.set_bind_group(0, &self.bind_group, &at);
                    pass.set_vertex_buffer(0, v.slice(..));
                    pass.set_index_buffer(i.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..b.index_count, 0, 0..1);
                    continue;
                }
                pass.set_bind_group(0, &self.bind_group, &at);
                if painted_look && !wire && self.painted_draw(&mut pass, &rs.device, d.id, None) {
                    continue;
                }
                if let (true, Some(mesh)) = (wire, &b.wire_bind) {
                    pass.set_pipeline(&self.wire_pipeline);
                    pass.set_bind_group(1, mesh, &[]);
                    pass.set_bind_group(2, quadwire::Flags::group(&self.quad, &b.quad), &[]);
                    pass.draw(0..b.index_count, 0..1);
                } else {
                    match &b.colour {
                        Some(c) => {
                            pass.set_pipeline(&self.colour_pipeline);
                            pass.set_vertex_buffer(1, c.buf.slice(..));
                        }
                        None => pass.set_pipeline(&self.pipeline),
                    }
                    pass.set_vertex_buffer(0, v.slice(..));
                    pass.set_index_buffer(i.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..b.index_count, 0, 0..1);
                }
            }
            if let Some(b) = self.preview.and_then(|(id, _)| self.buffers(Some(id))) {
                if let (Some(v), Some(i)) = (&b.vbuf, &b.ibuf) {
                    pass.set_pipeline(&self.preview_pipeline);
                    pass.set_bind_group(0, &self.bind_group, &[(MAX_DRAWS as u64 * SLOT) as u32]);
                    pass.set_vertex_buffer(0, v.slice(..));
                    pass.set_index_buffer(i.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..b.index_count, 0, 0..1);
                }
            }
            self.pictures.draw(&mut pass, true);
        }
        if let Some(t) = timer {
            enc.resolve_query_set(&t.set, 0..2, &t.resolve, 0);
            enc.copy_buffer_to_buffer(&t.resolve, 0, &t.read, 0, 16);
        }
        rs.queue.submit([enc.finish()]);
        if self.time_draws {
            let _ = rs.device.poll(wgpu::PollType::wait_indefinitely());
            self.last_draw_ms = started.elapsed().as_secs_f32() * 1000.0;
            self.last_gpu_ms = timer.and_then(|t| t.read_ms(&rs.device));
        }
        t.egui_id
    }

    /// Draws the whole model again, small, for the corner silhouette: a square of `size` pixels, flat black on
    /// `background`, from `globals` (the model's own camera, framed to fit). It is a second pass over every triangle,
    /// so the caller draws it only when the model or the way it's turned has changed. Returns the texture egui shows.
    pub fn render_corner(&mut self, rs: &RenderState, size: u32, globals: &Globals, background: [f64; 3], draws: &[Draw]) -> egui::TextureId {
        let size = [size.max(1), size.max(1)];
        if !self.corner.as_ref().is_some_and(|t| t.size == size) {
            self.corner = Some(make_targets(rs, size, self.corner.as_ref().map(|t| t.egui_id)));
        }
        let t = self.corner.as_ref().unwrap();
        write_slots(&rs.queue, &self.corner_globals, globals, draws);
        let timer = self.corner_timer.as_ref().filter(|_| self.time_draws);
        let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("corner") });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("corner silhouette"),
                timestamp_writes: timer.map(|t| wgpu::RenderPassTimestampWrites { query_set: &t.set, beginning_of_pass_write_index: Some(0), end_of_pass_write_index: Some(1) }),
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
            pass.set_pipeline(&self.pipeline);
            for (k, d) in draws.iter().take(MAX_DRAWS).enumerate() {
                let Some(b) = self.buffers(d.id) else { continue };
                let (Some(v), Some(i)) = (&b.vbuf, &b.ibuf) else { continue };
                pass.set_bind_group(0, &self.corner_bind, &[(k as u64 * SLOT) as u32]);
                pass.set_vertex_buffer(0, v.slice(..));
                pass.set_index_buffer(i.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..b.index_count, 0, 0..1);
            }
        }
        if let Some(t) = timer {
            enc.resolve_query_set(&t.set, 0..2, &t.resolve, 0);
            enc.copy_buffer_to_buffer(&t.resolve, 0, &t.read, 0, 16);
        }
        rs.queue.submit([enc.finish()]);
        self.last_corner_ms = None;
        if self.time_draws {
            let _ = rs.device.poll(wgpu::PollType::wait_indefinitely());
            self.last_corner_ms = timer.and_then(|t| t.read_ms(&rs.device));
        }
        t.egui_id
    }

    /// Draws the model into a small picture of its own, as the view shows it from `globals`, and starts bringing it back: nothing
    /// waits for the card, so the frame costs one more pass over the model and a copy of a few hundred kilobytes. Take the pixels
    /// with [`Renderer::thumb_take`], a frame or two later. A picture already on its way is dropped for the new one.
    pub fn render_thumb(&mut self, rs: &RenderState, size: [u32; 2], globals: &Globals, background: [f64; 3], draws: &[Draw]) {
        let size = [size[0].max(1), size[1].max(1)];
        // Drawn through the corner's globals (it draws in the same frame, but queue writes keep their order).
        let targets = make_targets(rs, size, None);
        let solid: Vec<Draw> = draws.iter().filter(|d| !d.ghost).copied().collect();
        write_slots(&rs.queue, &self.corner_globals, globals, &solid);
        let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("thumbnail") });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("thumbnail"),
                timestamp_writes: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.msaa,
                    depth_slice: None,
                    resolve_target: Some(&targets.resolve),
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: background[0], g: background[1], b: background[2], a: 1.0 }), store: wgpu::StoreOp::Discard },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: &targets.depth, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }), stencil_ops: None }),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            // The objects that show, solid (a ghost is a way of looking, left out of the picture).
            for (k, d) in solid.iter().take(MAX_DRAWS).enumerate() {
                let Some(b) = self.buffers(d.id) else { continue };
                let (Some(v), Some(i)) = (&b.vbuf, &b.ibuf) else { continue };
                match &b.colour {
                    Some(c) => {
                        pass.set_pipeline(&self.colour_pipeline);
                        pass.set_vertex_buffer(1, c.buf.slice(..));
                    }
                    None => pass.set_pipeline(&self.pipeline),
                }
                pass.set_bind_group(0, &self.corner_bind, &[(k as u64 * SLOT) as u32]);
                pass.set_vertex_buffer(0, v.slice(..));
                pass.set_index_buffer(i.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..b.index_count, 0, 0..1);
            }
        }
        let row = (size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = rs.device.create_buffer(&wgpu::BufferDescriptor { label: Some("thumbnail"), size: (row * size[1]) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        enc.copy_texture_to_buffer(
            targets.resolve_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(size[1]) } },
            wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
        );
        rs.queue.submit([enc.finish()]);
        let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ready.clone();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| flag.store(r.is_ok(), std::sync::atomic::Ordering::Release));
        self.thumb = Some(Thumb { targets, buffer, row, ready });
    }

    /// The thumbnail's width, height and RGBA bytes once the card has brought them (asking the driver, without waiting, to get on with it), or none yet.
    pub fn thumb_take(&mut self, device: &wgpu::Device) -> Option<(u32, u32, Vec<u8>)> {
        let t = self.thumb.as_ref()?;
        let _ = device.poll(wgpu::PollType::Poll);
        if !t.ready.load(std::sync::atomic::Ordering::Acquire) {
            return None;
        }
        let t = self.thumb.take()?;
        let [w, h] = t.targets.size;
        let data = t.buffer.slice(..).get_mapped_range().ok()?;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            out.extend_from_slice(&data[(y * t.row) as usize..(y * t.row + w * 4) as usize]);
        }
        drop(data);
        t.buffer.unmap();
        Some((w, h, out))
    }

    /// The texture the corner silhouette was last drawn into.
    pub fn corner_texture_id(&self) -> Option<egui::TextureId> {
        self.corner.as_ref().map(|t| t.egui_id)
    }
}

/// The multisampled target, the resolved picture egui shows, and the depth, at `size`; `reuse` is the id of
/// a texture egui already shows, which takes the new picture so the id stays the same.
fn make_targets(rs: &RenderState, size: [u32; 2], reuse: Option<egui::TextureId>) -> Targets {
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
    let resolve_tex = make("view resolve", wgpu::TextureFormat::Rgba8Unorm, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC, &[COLOR_FORMAT]);
    let resolve = resolve_tex.create_view(&wgpu::TextureViewDescriptor { format: Some(COLOR_FORMAT), ..Default::default() });
    let display = resolve_tex.create_view(&Default::default());
    let depth = make("view depth", DEPTH_FORMAT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT, &[]).create_view(&Default::default());
    let mut renderer = rs.renderer.write();
    let egui_id = match reuse {
        Some(old) => {
            renderer.update_egui_texture_from_wgpu_texture(device, &display, wgpu::FilterMode::Nearest, old);
            old
        }
        None => renderer.register_native_texture(device, &display, wgpu::FilterMode::Nearest),
    };
    Targets { size, msaa, resolve, resolve_tex, depth, egui_id }
}

/// Appends to `out` the triangles of the mesh that aren't hidden, reading on from triangle `from` until `out` holds `want`
/// of them or the triangles run out. Returns where it got to.
fn gather(mesh: &SculptMesh, from: usize, want: usize, out: &mut Vec<[u32; 3]>) -> usize {
    let n = mesh.tris.len();
    if !mesh.hide.any() {
        let end = from.saturating_add(want).min(n);
        out.extend_from_slice(&mesh.tris[from..end]);
        return end;
    }
    let bits = mesh.hide.bits();
    if mesh.slack {
        // Slot for slot: a hidden triangle is a blank one, so the list is as long as the slots and a slot written later knows where to go.
        let end = from.saturating_add(want).min(n);
        for t in from..end {
            out.push(if bits.get(t >> 6).is_some_and(|w| w >> (t & 63) & 1 == 1) { [0, 0, 0] } else { mesh.tris[t] });
        }
        return end;
    }
    let mut t = from;
    while t < n && out.len() < want {
        let word = bits[t >> 6];
        // Whole words of hidden triangles are skipped at once, and of shown ones taken at once.
        if t & 63 == 0 && t + 64 <= n {
            if word == u64::MAX {
                t += 64;
                continue;
            }
            if word == 0 && out.len() + 64 <= want {
                out.extend_from_slice(&mesh.tris[t..t + 64]);
                t += 64;
                continue;
            }
        }
        if word >> (t & 63) & 1 == 0 {
            out.push(mesh.tris[t]);
        }
        t += 1;
    }
    t
}

/// The matcaps as one array texture, a layer each, in `Look` order. Made here rather than loaded
/// from files, so there is nothing to ship (and nothing else's licence to carry).
fn matcap_texture(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("matcaps"),
        size: wgpu::Extent3d { width: MATCAP_SIZE, height: MATCAP_SIZE, depth_or_array_layers: Look::MATCAPS as u32 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (layer, look) in Look::ALL.iter().filter(|l| l.is_matcap()).enumerate() {
        let pixels = matcap_pixels(*look);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d { x: 0, y: 0, z: layer as u32 }, aspect: wgpu::TextureAspect::All },
            &pixels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(MATCAP_SIZE * 4), rows_per_image: Some(MATCAP_SIZE) },
            wgpu::Extent3d { width: MATCAP_SIZE, height: MATCAP_SIZE, depth_or_array_layers: 1 },
        );
    }
    texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() })
}

/// Whether the card's list of triangles for this mesh is its slots one for one: when nothing is hidden, or when dynamic topology has
/// given the mesh slots to fill (and a hidden one is blanked instead of left out).
pub(crate) fn slot_order(mesh: &SculptMesh) -> bool {
    mesh.slack || !mesh.hide.any()
}

/// How many triangles the card's list holds.
fn drawn_tris(mesh: &SculptMesh) -> usize {
    if slot_order(mesh) { mesh.tris.len() } else { mesh.hide.visible(mesh.tris.len()) }
}

#[cfg(test)]
mod tests {
    use super::{GpuTimer, drawn_tris, gather, slot_order};
    use crate::mesh::SculptMesh;

    #[test]
    fn a_mesh_with_slots_to_fill_keeps_its_list_slot_for_slot_with_the_hidden_ones_blank() {
        let mut m = SculptMesh::icosphere(2, 1.0);
        let n = m.tris.len();
        let mut bits = vec![0u64; crate::hide::words_for(n)];
        for t in (0..n).step_by(3) {
            bits[t >> 6] |= 1 << (t & 63);
        }
        m.set_hidden(bits);
        let shown = n - m.hide.count();
        let (mut packed, mut slots) = (Vec::new(), Vec::new());
        assert!(!slot_order(&m));
        assert_eq!((drawn_tris(&m), gather(&m, 0, usize::MAX, &mut packed)), (shown, n));
        assert_eq!(packed.len(), shown, "packed to the triangles shown");
        m.slack = true;
        assert!(slot_order(&m));
        assert_eq!((drawn_tris(&m), gather(&m, 0, usize::MAX, &mut slots)), (n, n));
        assert_eq!(slots.len(), n, "one a slot");
        for t in 0..n {
            assert_eq!(slots[t], if m.hide.tri(t) { [0, 0, 0] } else { m.tris[t] }, "slot {t}");
        }
        // Sent a few at a time, it comes out the same.
        let mut again = Vec::new();
        let mut at = 0;
        while at < n {
            at = gather(&m, at, 7, &mut again);
        }
        assert_eq!(again, slots);
    }


    #[test]
    fn timestamps_become_milliseconds_or_nothing() {
        // 1,000 ticks of 1,000 ns each (a tick of 0.001 ms) is a millisecond.
        assert_eq!(GpuTimer::span_ms(5_000, 6_000, 0.001), Some(1.0));
        assert_eq!(GpuTimer::span_ms(0, 6_000, 0.001), None, "never written");
        assert_eq!(GpuTimer::span_ms(6_000, 5_000, 0.001), None, "the clock wrapped");
        assert_eq!(GpuTimer::span_ms(6_000, 6_000, 0.001), None);
    }
}
