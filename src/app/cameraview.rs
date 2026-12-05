//! The camera's own menu entries and the hooks the view calls each frame: the lens and the sides
//! to look from in **View**, saved views, the gizmo in the corner, and holding A while turning to
//! settle on the nearest side. The maths is in `camera.rs` and `camviews.rs`.

use crate::theme::Menus as _;
use egui::containers::menu::{MenuConfig, SubMenuButton};
use egui::{Context, PopupCloseBehavior, Vec2};
use glam::Vec3;

use super::BarroApp;
use crate::camera::{FOCAL_PRESETS, OrbitCamera, Snap, Turning, focal_for_fov, fov_for_focal, preset_for_fov};
use crate::camviews::{Gizmo, SavedViews, nearest_axis};
use crate::keymap::{Action, Mods};

#[derive(Default)]
pub(super) struct CameraUi {
    pub gizmo: Gizmo,
    pub views: SavedViews,
    /// While A is held and the view turns: a camera that takes the whole turn, so the view can
    /// settle on whichever side that turn is nearest.
    pub aim: Option<OrbitCamera>,
}

/// What each lens is for, for the hover words.
fn lens_note(mm: f32) -> &'static str {
    match mm as u32 {
        24 => "Wide: the model grows large near you and small far away. Good for close work on a big form.",
        35 => "A little wide: some perspective, never bent.",
        50 => "The plain view, close to how the eye sees it. Barro opens with this.",
        85 => "Flat and calm: the portrait lens, for faces and profiles.",
        _ => "Long: almost no perspective, for judging a profile or proportions.",
    }
}

impl BarroApp {
    fn now(ctx: &Context) -> f64 {
        ctx.input(|i| i.time)
    }

    /// The camera's part of the **View** menu: the lens, the side to look from, and saved views.
    pub(super) fn camera_menu(&mut self, ui: &mut egui::Ui) {
        let now = Self::now(ui.ctx());
        ui.separator();
        let current = if self.cam.ortho { None } else { preset_for_fov(self.cam.fov_y) };
        let title = if self.cam.ortho { "Lens (orthographic)".to_string() } else { format!("Lens ({:.0} mm)", focal_for_fov(self.cam.fov_y)) };
        ui.menu(title, |ui| {
            for mm in FOCAL_PRESETS {
                if ui.selectable_label(current == Some(mm), format!("{mm:.0} mm")).on_hover_text(lens_note(mm)).clicked() {
                    // Out of orthographic first (the model keeps its size at the target), then the lens eases in.
                    self.cam.set_ortho(false);
                    self.cam.set_lens(fov_for_focal(mm), now);
                }
            }
            if ui.selectable_label(self.cam.ortho, "Orthographic").on_hover_text("No perspective: parallel lines stay parallel, and the model is the same size near and far").clicked() {
                let on = !self.cam.ortho;
                self.cam.set_ortho(on);
            }
        })
        .response
        .on_hover_text("How much perspective the view has: a short lens is wide and bold, a long one is flat");
        ui.separator();
        ui.menu("Look from", |ui| {
            for s in Snap::ALL {
                if ui.selectable_label(self.cam.snapped() == Some(s), s.name()).clicked() {
                    self.cam.snap_to(s, now);
                    ui.close();
                }
            }
        })
        .response
        .on_hover_text("Swing round to look along an axis (or click a dot on the gizmo in the corner of the view)");
        let n = self.camui.views.list.len();
        // Typing a name is a click inside the submenu, which would close it by default; only a click outside does.
        let config = MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside);
        let title = if n == 0 { "Saved views".to_string() } else { format!("Saved views ({n})") };
        SubMenuButton::new(title)
            .config(config)
            .ui(ui, |ui| self.saved_views_menu(ui, now))
            .0
            .on_hover_text("Keep where the camera is, with its lens, under a name, and swing back to it later");
    }

    fn saved_views_menu(&mut self, ui: &mut egui::Ui, now: f64) {
        ui.set_width(190.0);
        let mut recall = None;
        let mut delete = None;
        let mut rename = None;
        let mut renamed = None;
        for v in &self.camui.views.list {
            ui.horizontal(|ui| {
                if let Some((from, typed)) = self.camui.views.renaming.as_mut().filter(|(from, _)| *from == v.name) {
                    // Typing the new name: Enter or a click away keeps it, Escape leaves the old one.
                    let edit = ui.add(egui::TextEdit::singleline(typed).desired_width(150.0));
                    if !edit.has_focus() && !edit.lost_focus() {
                        edit.request_focus();
                    }
                    if edit.lost_focus() {
                        renamed = Some((from.clone(), if ui.input(|i| i.key_pressed(egui::Key::Escape)) { None } else { Some(typed.clone()) }));
                    }
                    return;
                }
                if ui.add_sized([126.0, 20.0], egui::Button::new(&v.name).truncate().frame_when_inactive(false)).on_hover_text("Swing to this view").clicked() {
                    recall = Some(v.name.clone());
                }
                if ui.small_button("Aa").on_hover_text("Rename this view").clicked() {
                    rename = Some(v.name.clone());
                }
                if ui.small_button("\u{d7}").on_hover_text("Forget this view").clicked() {
                    delete = Some(v.name.clone());
                }
            });
        }
        if let Some(name) = rename {
            self.camui.views.renaming = Some((name.clone(), name));
        }
        if let Some((from, to)) = renamed {
            self.camui.views.renaming = None;
            if let Some(to) = to
                && to.trim() != from
                && self.camui.views.rename(&from, &to)
            {
                self.files.changed();
            }
        }
        if let Some(name) = delete {
            self.camui.views.remove(&name);
            self.files.changed();
        }
        if let Some(name) = recall
            && let Some(v) = self.camui.views.get(&name)
        {
            let to = v.pose();
            self.cam.recall(to, now);
            ui.close();
        }
        if !self.camui.views.list.is_empty() {
            ui.separator();
        }
        let hint = self.camui.views.next_name();
        let typed = ui.add(egui::TextEdit::singleline(&mut self.camui.views.typing).hint_text(hint).desired_width(170.0));
        let enter = typed.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let save = ui.button("Save this view").on_hover_text("Keep the camera as it is under the name above; a name already used is replaced").clicked();
        if save || enter {
            let name = std::mem::take(&mut self.camui.views.typing);
            self.camui.views.save(&name, &self.cam);
            self.files.changed();
            ui.close();
        }
    }

    /// A turn of the view. With A held it takes the nearest side instead, swinging there, so you can
    /// flick towards where you want to look from and let the view settle square.
    pub(super) fn camera_orbit(&mut self, ctx: &Context, delta: Vec2, pivot: Vec3) {
        let aligning = self.keys.held(ctx, Action::SnapOrbit) || self.nav_preset().snaps(Mods::of(&ctx.input(|i| i.modifiers)));
        if !aligning {
            self.camui.aim = None;
            self.cam.cancel_snap();
            self.cam.turn(delta.x, delta.y, pivot, Turning::Turntable);
            return;
        }
        let mut aim = self.camui.aim.take().unwrap_or_else(|| {
            let mut c = self.cam.clone();
            c.cancel_snap();
            c
        });
        aim.turn(delta.x, delta.y, pivot, Turning::Turntable);
        let near = nearest_axis(aim.rot);
        if self.cam.snapping_to() != Some(near) && !(self.cam.snapped() == Some(near) && !self.cam.snapping()) {
            self.cam.snap_to(near, Self::now(ctx));
        }
        self.camui.aim = Some(aim);
    }

    /// The preset that says how a drag moves the view; Barro's own until one is chosen.
    pub(super) fn nav_preset(&self) -> crate::navpreset::Preset {
        self.keys.preset.unwrap_or(crate::navpreset::Preset::Barro)
    }

    /// What the number pad (or whatever else has the keys) does to the view: the six sides, perspective or flat, and steps of a turn.
    /// The number row is left alone, since it picks brushes (a pad press also takes away the row's twin, in `shortcuts`).
    pub(super) fn camera_numpad(&mut self, ctx: &Context) {
        for (action, side) in [
            (Action::ViewFront, Snap::Front),
            (Action::ViewBack, Snap::Back),
            (Action::ViewRight, Snap::Right),
            (Action::ViewLeft, Snap::Left),
            (Action::ViewTop, Snap::Top),
            (Action::ViewBottom, Snap::Bottom),
        ] {
            if self.keys.fired(ctx, action) {
                self.cam.snap_to(side, Self::now(ctx));
                ctx.request_repaint();
            }
        }
        if self.keys.fired(ctx, Action::ViewOrtho) {
            let on = !self.cam.ortho;
            self.cam.set_ortho(on);
        }
        // A step of a turn is 15 degrees, as Blender's is.
        let step = 15f32.to_radians();
        let pivot = self.scene_bounds().centre();
        for (action, yaw, pitch) in [(Action::TurnLeft, -step, 0.0), (Action::TurnRight, step, 0.0), (Action::TurnUp, 0.0, -step), (Action::TurnDown, 0.0, step)] {
            if self.keys.fired(ctx, action) {
                self.cam.step_turn(yaw, pitch, pivot);
                ctx.request_repaint();
            }
        }
    }

    /// Carries a swing on a step, and asks for the next frame while it is still moving.
    pub(super) fn camera_step(&mut self, ctx: &Context) {
        if self.cam.snapping() && self.cam.tick(Self::now(ctx)) {
            ctx.request_repaint();
        }
    }

    /// The gizmo in the corner; a click on a side starts the swing there.
    pub(super) fn camera_gizmo(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        if let Some(side) = self.camui.gizmo.show(ui, rect, &self.cam, self.screen.dock.gizmo_left()) {
            self.cam.snap_to(side, Self::now(ui.ctx()));
            ui.ctx().request_repaint();
        }
    }
}
