//! The ray-traced picture's side of the window: copying the visible objects a slice a frame (the tree and the trace are built and run on a worker, `tracer.rs`),
//! and the popover that shows the picture coming up pass by pass, with **Stop and save** (what there is so far) and **Cancel**.
//!
//! The model is copied as it stands when the picture is asked for, so you can sculpt on while it is traced; only the few frames the copy takes (a
//! slice of 100 thousand points each, so about 30 of them at 5 million triangles) hold the brushes still. It never runs in the sculpting loop.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use eframe::egui_wgpu::RenderState;
use egui::{Align2, Context, RichText};

use super::BarroApp;
use super::picture::{Inputs, Settings};
use crate::picture::Background;
use crate::raytrace::Part;
use crate::renderer::Draw;
use crate::theme::{self, pal};
use crate::tracer::{self, Camera, Material, Setup, Shared};

/// Points copied off the model a frame.
const COPY_PER_FRAME: usize = 100_000;

/// A trace asked for and being copied.
struct Copying {
    inputs: Inputs,
    settings: Settings,
    size: [u32; 2],
    path: PathBuf,
    draws: Vec<Draw>,
    parts: Vec<Part>,
}

/// A trace on its worker.
struct Running {
    shared: Arc<Shared>,
    size: [u32; 2],
    texture: Option<(egui::TextureId, [u32; 2])>,
}

#[derive(Default)]
pub struct Trace {
    asked: Option<Copying>,
    /// Copied, waiting for the part of the frame that has the card to start the worker.
    ready: Option<(Vec<Part>, Setup, PathBuf, Settings, [u32; 2])>,
    running: Option<Running>,
    /// What to say when it ends, for the window to pick up.
    pub said: Option<String>,
    pub problem: Option<String>,
}

impl Trace {
    pub fn ask(&mut self, inputs: Inputs, size: [u32; 2], settings: Settings, path: PathBuf) {
        let draws: Vec<Draw> = inputs.draws.iter().filter(|d| !d.ghost).copied().collect();
        self.asked = Some(Copying { inputs, settings, size, path, draws, parts: Vec::new() });
    }

    /// Whether the clay is being copied (and mustn't change under it).
    pub fn holding(&self) -> bool {
        self.asked.is_some() || self.ready.is_some()
    }

    pub fn working(&self) -> bool {
        self.holding() || self.running.is_some()
    }

    /// Stops it, throwing away what there is.
    pub fn cancel(&mut self) {
        self.asked = None;
        self.ready = None;
        if let Some(r) = &self.running {
            r.shared.cancel.store(true, Ordering::Release);
        }
    }

    /// Starts the worker once the copy is done, shows its preview, and sees to its end.
    pub fn step(&mut self, rs: &RenderState, ctx: &Context) {
        if let Some((parts, setup, path, settings, size)) = self.ready.take() {
            let shared = Arc::new(Shared::new(settings.samples));
            let (device, queue, ctx2, s2) = (rs.device.clone(), rs.queue.clone(), ctx.clone(), shared.clone());
            std::thread::Builder::new().name("ray tracer".into()).spawn(move || tracer::run(device, queue, parts, setup, s2, ctx2, path)).expect("the ray tracer's thread couldn't start");
            self.running = Some(Running { shared, size, texture: None });
        }
        let Some(r) = self.running.as_mut() else { return };
        if r.texture.is_none() {
            let held = r.shared.preview.lock().unwrap().clone();
            if let Some((tex, size)) = held {
                let view = tex.create_view(&Default::default());
                let id = rs.renderer.write().register_native_texture(&rs.device, &view, eframe::wgpu::FilterMode::Linear);
                r.texture = Some((id, size));
            }
        }
        let done = r.shared.result.lock().unwrap().take();
        if let Some(done) = done {
            if let Some((id, _)) = r.texture.take() {
                rs.renderer.write().free_texture(&id);
            }
            self.running = None;
            match done {
                Ok(text) => self.said = Some(text),
                Err(e) if e == "Stopped" => self.said = Some("Stopped: nothing was saved".to_string()),
                Err(e) => self.problem = Some(e),
            }
        } else {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

impl BarroApp {
    /// Once a frame: copies a slice of the objects for a trace asked for, and draws the popover of one under way.
    pub(super) fn trace_frame(&mut self, ctx: &Context) {
        if self.picture.trace.asked.is_some() {
            self.trace_copy(ctx);
        }
        if let Some(t) = self.picture.trace.said.take() {
            self.picture.say(t);
        }
        if let Some(t) = self.picture.trace.problem.take() {
            self.picture.fail(t);
        }
        self.trace_popover(ctx);
    }

    fn trace_copy(&mut self, ctx: &Context) {
        let mut c = self.picture.trace.asked.take().expect("checked");
        if c.parts.is_empty() {
            c.parts = c.draws.iter().map(|d| Part::begin(self.mesh_of_draw(d), glam::Affine3A::from_mat4(d.model))).collect();
        }
        let mut budget = COPY_PER_FRAME;
        for (i, d) in c.draws.iter().enumerate() {
            let mesh = self.mesh_of_draw(d);
            let part = &mut c.parts[i];
            while part.pos.len() < mesh.pos.len() && budget > 0 {
                let before = part.pos.len();
                part.read(mesh, budget);
                budget -= (part.pos.len() - before).min(budget);
            }
            if budget == 0 {
                break;
            }
        }
        let done = c.draws.iter().enumerate().all(|(i, d)| c.parts[i].pos.len() >= self.mesh_of_draw(d).pos.len());
        if !done {
            self.picture.trace.asked = Some(c);
            ctx.request_repaint();
            return;
        }
        let aspect = c.size[0] as f32 / c.size[1].max(1) as f32;
        let camera = Camera::of(&c.inputs.cam, aspect);
        let (key, up) = Setup::lit_for(&camera);
        let g = c.inputs.ground;
        let setup = Setup {
            size: c.size,
            samples: c.settings.samples,
            transparent: c.settings.background == Background::Transparent,
            ground: [g[0] as f32, g[1] as f32, g[2] as f32],
            camera,
            material: Material::of(c.inputs.view.look),
            key,
            up,
        };
        self.picture.trace.ready = Some((c.parts, setup, c.path, c.settings, c.size));
        ctx.request_repaint();
    }

    /// The mesh a draw is of.
    fn mesh_of_draw(&self, d: &Draw) -> &crate::mesh::SculptMesh {
        match d.id {
            None => &self.mesh,
            Some(id) => self.objs.list.iter().find(|o| o.id == id).and_then(|o| o.parked.as_ref()).map_or(&self.mesh, |p| &p.mesh),
        }
    }

    fn trace_popover(&mut self, ctx: &Context) {
        let Some(r) = &self.picture.trace.running else { return };
        let p = pal();
        let done = r.shared.done.load(Ordering::Acquire);
        let total = r.shared.total;
        let phase = r.shared.phase.lock().unwrap().clone();
        let stopping = r.shared.stop.load(Ordering::Acquire);
        let [w, h] = r.size;
        let texture = r.texture;
        let (mut stop, mut cancel) = (false, false);
        egui::Window::new("Ray-traced picture").id(egui::Id::new("trace popover")).collapsible(false).resizable(false).anchor(Align2::RIGHT_TOP, [-16.0 - crate::layout::right_in(ctx), 60.0]).show(ctx, |ui| {
            let wide = 560.0f32.min(w as f32);
            let high = wide * h as f32 / w.max(1) as f32;
            match texture {
                Some((id, _)) if done > 0 => {
                    ui.image(egui::load::SizedTexture::new(id, [wide, high]));
                }
                _ => {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(wide, high.min(300.0)), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 4.0, p.panel_line);
                    ui.painter().text(rect.center(), Align2::CENTER_CENTER, &phase, theme::medium(13.0), p.text_2);
                }
            }
            ui.add_space(4.0);
            let line = if total == 0 || phase != "Tracing" { phase.clone() } else { format!("{done} of {total} samples a pixel, {w} x {h}{}", if stopping { ", finishing the pass" } else { "" }) };
            ui.label(RichText::new(line).font(theme::mono(12.0)).color(p.text));
            ui.add(egui::ProgressBar::new(if total == 0 { 0.0 } else { done as f32 / total as f32 }).desired_width(wide));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                stop = ui.add_enabled(!stopping && phase == "Tracing", egui::Button::new("Stop and save")).on_hover_text("Finish the pass in hand and save the picture as it is: fewer samples are grainier").clicked();
                cancel = ui.button("Cancel").on_hover_text("Throw it away").clicked();
            });
        });
        if let Some(r) = &self.picture.trace.running {
            if stop {
                r.shared.stop.store(true, Ordering::Release);
            }
            if cancel {
                r.shared.cancel.store(true, Ordering::Release);
            }
        }
    }
}
