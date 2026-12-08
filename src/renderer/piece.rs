//! A picture of the view drawn offscreen, a tile at a time and a slice of the model at a time, for **Save a picture** and **Save a turntable**.
//!
//! It is the view's own pipelines run into targets of its own (never the window's), so the window never changes size, and a picture
//! can be any size: one tile is at most `picture::TILE` a side, and the view's projection is narrowed to the tile (`picture::tile_clip`)
//! so the tiles join up pixel for pixel. A tile is drawn as several passes over a share of the model's triangles each, loading what the
//! last left, and a pass is sent only once the card has finished the one before, so the window's own frame never waits behind more than
//! a few milliseconds of it. The finished tile's pixels are copied into a buffer the caller reads on a worker.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

/// How many triangles a pass draws, and how many passes a step sends (about 2 to 4 ms of the card at 5 million triangles).
const PASS_TRIS: u32 = 800_000;
const PASSES_PER_STEP: u32 = 3;

/// What to draw: one tile of a picture of `size`, as the view shows it from `globals`.
pub struct PieceSpec {
    /// The whole picture's size, and the tile of it this is.
    pub size: [u32; 2],
    pub tile: crate::picture::Tile,
    pub globals: Globals,
    /// Behind the model, as the clear colour (straight, not premultiplied; a transparent background is alpha nought).
    pub background: [f64; 4],
    pub wire: bool,
    pub draws: Vec<Draw>,
}

/// The targets a tile is drawn in (kept for the next tile of the same size).
pub struct PieceTargets {
    size: [u32; 2],
    msaa: wgpu::TextureView,
    resolve: wgpu::TextureView,
    resolve_tex: wgpu::Texture,
    depth: wgpu::TextureView,
}

impl PieceTargets {
    fn new(device: &wgpu::Device, size: [u32; 2]) -> PieceTargets {
        let make = |label: &str, format, samples, usage, view_formats: &[wgpu::TextureFormat]| {
            device.create_texture(&wgpu::TextureDescriptor { label: Some(label), size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: samples, dimension: wgpu::TextureDimension::D2, format, usage, view_formats })
        };
        let msaa = make("picture msaa", COLOR_FORMAT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT, &[]).create_view(&Default::default());
        let resolve_tex = make("picture resolve", wgpu::TextureFormat::Rgba8Unorm, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC, &[COLOR_FORMAT]);
        let resolve = resolve_tex.create_view(&wgpu::TextureViewDescriptor { format: Some(COLOR_FORMAT), ..Default::default() });
        let depth = make("picture depth", DEPTH_FORMAT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT, &[]).create_view(&Default::default());
        PieceTargets { size, msaa, resolve, resolve_tex, depth }
    }
}

/// A tile being drawn.
pub struct PieceRun {
    spec: PieceSpec,
    targets: PieceTargets,
    /// Where the next pass starts: the draw, and the index in it.
    draw: usize,
    index: u32,
    passes: u32,
    /// The pass sent last, and the flag the card sets when it has finished it, and when it was sent.
    busy: Option<(Arc<AtomicBool>, std::time::Instant)>,
    done: bool,
}

/// A tile's pixels on their way back from the card.
pub struct PieceOut {
    pub tile: crate::picture::Tile,
    buffer: wgpu::Buffer,
    row: u32,
    device: wgpu::Device,
}

impl PieceOut {
    /// Waits for the card (call this on a worker, not the window's thread) and copies the tile's rows into `canvas`, a picture of
    /// `size` as RGBA bytes row by row.
    pub fn read_into(self, canvas: &mut [u8], size: [u32; 2]) {
        let slice = self.buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r.is_ok());
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        if rx.recv().unwrap_or(false) {
            if let Ok(data) = slice.get_mapped_range() {
                let t = self.tile;
                for y in 0..t.h {
                    let from = (y * self.row) as usize;
                    let to = (((t.y + y) * size[0] + t.x) * 4) as usize;
                    canvas[to..to + (t.w * 4) as usize].copy_from_slice(&data[from..from + (t.w * 4) as usize]);
                }
            }
        }
        self.buffer.unmap();
    }
}

impl Renderer {
    /// Whether the card has the whole of every model (none is on its way), so a picture is of what's on the screen.
    pub fn piece_ready(&self) -> bool {
        !self.streaming() && !self.indexing() && self.painted_ready()
    }

    /// Starts drawing a tile. `reuse` is the targets of the last tile if it was the same size.
    pub fn piece_begin(&mut self, rs: &RenderState, mut spec: PieceSpec, reuse: Option<PieceTargets>) -> PieceRun {
        let size = [spec.tile.w, spec.tile.h];
        let targets = reuse.filter(|t| t.size == size).unwrap_or_else(|| PieceTargets::new(&rs.device, size));
        // The view's projection narrowed to the tile.
        let clip = crate::picture::tile_clip(spec.size, spec.tile);
        spec.globals.view_proj = (clip * Mat4::from_cols_array_2d(&spec.globals.view_proj)).to_cols_array_2d();
        let solid: Vec<Draw> = spec.draws.iter().filter(|d| !d.ghost).copied().collect();
        spec.draws = solid;
        PieceRun { spec, targets, draw: 0, index: 0, passes: 0, busy: None, done: false }
    }

    /// Sends the next few passes, if the card has finished the last of the ones before. Returns the tile's pixels' way back once the last
    /// pass of the tile is sent. (The card's time can't be read from the window's thread without waiting, so a step is a fixed few passes of
    /// a fixed share of the model, about what a frame of the view costs the card at 5 million triangles.)
    pub fn piece_step(&mut self, rs: &RenderState, run: &mut PieceRun) -> Option<PieceOut> {
        let _ = rs.device.poll(wgpu::PollType::Poll);
        if let Some((flag, _)) = &run.busy {
            if !flag.load(Ordering::Acquire) {
                return None;
            }
            run.busy = None;
        }
        let mut out = None;
        for _ in 0..PASSES_PER_STEP {
            if run.done {
                break;
            }
            out = self.piece_pass(rs, run);
        }
        let flag = Arc::new(AtomicBool::new(false));
        let f2 = flag.clone();
        rs.queue.on_submitted_work_done(move || f2.store(true, Ordering::Release));
        run.busy = Some((flag, std::time::Instant::now()));
        out
    }

    fn piece_pass(&mut self, rs: &RenderState, run: &mut PieceRun) -> Option<PieceOut> {
        // The next share of the model: up to `pass_tris` triangles of the draws that have anything.
        let want = PASS_TRIS * 3;
        let painted_look = run.spec.globals.show[3] > 0.5;
        let mut share: Vec<(usize, u32, u32)> = Vec::new();
        let mut left = want;
        while run.draw < run.spec.draws.len() && left > 0 {
            let id = run.spec.draws[run.draw].id;
            let clay = self.buffers(id).filter(|b| b.vbuf.is_some() && b.ibuf.is_some()).map_or(0, |b| b.index_count);
            // A painted model's corners are all its triangles', so the passes count those.
            let total = if painted_look && !run.spec.wire && clay > 0 { self.painted_corners(id).unwrap_or(clay) } else { clay };
            let take = (total.saturating_sub(run.index)).min(left) / 3 * 3;
            if take > 0 {
                share.push((run.draw, run.index, take));
                run.index += take;
                left -= take;
            }
            if run.index >= total {
                run.draw += 1;
                run.index = 0;
            } else if take == 0 {
                break;
            }
        }
        let last = run.draw >= run.spec.draws.len();
        let first = run.passes == 0;
        if first {
            write_slots(&rs.queue, &self.corner_globals, &run.spec.globals, &run.spec.draws);
        }
        let t = &run.targets;
        let bg = run.spec.background;
        let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("picture") });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("picture"),
                timestamp_writes: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.msaa,
                    depth_slice: None,
                    resolve_target: last.then_some(&t.resolve),
                    ops: wgpu::Operations { load: if first { wgpu::LoadOp::Clear(wgpu::Color { r: bg[0], g: bg[1], b: bg[2], a: bg[3] }) } else { wgpu::LoadOp::Load }, store: if last { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store } },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations { load: if first { wgpu::LoadOp::Clear(1.0) } else { wgpu::LoadOp::Load }, store: if last { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store } }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            for &(k, from, count) in &share {
                let Some(b) = self.buffers(run.spec.draws[k].id) else { continue };
                let (Some(v), Some(i)) = (&b.vbuf, &b.ibuf) else { continue };
                pass.set_bind_group(0, &self.corner_bind, &[(k as u64 * SLOT) as u32]);
                if painted_look && !run.spec.wire && self.painted_draw(&mut pass, &rs.device, run.spec.draws[k].id, Some(from..from + count)) {
                    continue;
                }
                if let (true, Some(mesh)) = (run.spec.wire, &b.wire_bind) {
                    pass.set_pipeline(&self.wire_pipeline);
                    pass.set_bind_group(1, mesh, &[]);
                    pass.set_bind_group(2, super::quadwire::Flags::group(&self.quad, &b.quad), &[]);
                    pass.draw(from..from + count, 0..1);
                } else {
                    pass.set_pipeline(&self.pipeline);
                    pass.set_vertex_buffer(0, v.slice(..));
                    pass.set_index_buffer(i.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(from..from + count, 0, 0..1);
                }
            }
        }
        run.passes += 1;
        let mut out = None;
        if last {
            run.done = true;
            let [w, h] = [run.spec.tile.w, run.spec.tile.h];
            let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            let buffer = rs.device.create_buffer(&wgpu::BufferDescriptor { label: Some("picture tile"), size: (row * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
            enc.copy_texture_to_buffer(
                run.targets.resolve_tex.as_image_copy(),
                wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            out = Some(PieceOut { tile: run.spec.tile, buffer, row, device: rs.device.clone() });
        }
        rs.queue.submit([enc.finish()]);
        out
    }

    /// The targets of a finished tile, to draw the next of the same size into.
    pub fn piece_targets(run: PieceRun) -> PieceTargets {
        run.targets
    }
}
