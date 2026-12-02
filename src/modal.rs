//! Questions and messages that must be answered before anything else: drawn over everything (panels, menus, the brushes), with
//! the rest of the window dimmed behind and nothing under it taking a click, a stroke or a key until the box is dealt with.
//!
//! Built the way `egui::Window` is called, so a confirmation reads the same: `Modal::new("Save first?").show(ctx, |ui| ...)`.
//! A menu or drop-down left open when one comes up is closed, so it can't sit over the question.

use egui::{Color32, Context, Frame, Id, Margin, RichText, Ui};

use crate::theme::pal;

pub struct Modal<'a> {
    title: String,
    id: Option<Id>,
    open: Option<&'a mut bool>,
    width: Option<f32>,
}

impl<'a> Modal<'a> {
    pub fn new(title: impl Into<String>) -> Modal<'a> {
        Modal { title: title.into(), id: None, open: None, width: None }
    }

    /// Its own id, for a box whose title changes.
    pub fn id(mut self, id: Id) -> Self {
        self.id = Some(id);
        self
    }

    /// A box that can be put away: an × in its corner, and Escape, set this false.
    pub fn open(mut self, open: &'a mut bool) -> Self {
        self.open = Some(open);
        self
    }

    pub fn default_width(mut self, w: f32) -> Self {
        self.width = Some(w);
        self
    }

    pub fn show<R>(self, ctx: &Context, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
        let Modal { title, id, open, width } = self;
        if open.as_deref() == Some(&false) {
            return None;
        }
        let id = id.unwrap_or_else(|| Id::NULL.with(("modal", &title)));
        let area = egui::Modal::default_area(id);
        let layer = area.layer();
        // The first frame up: menus and drop-downs already open are put away, so they can't sit over it.
        let nr = ctx.cumulative_frame_nr();
        let fresh = ctx.data_mut(|d| {
            let seen = d.get_temp::<u64>(id).is_some_and(|f| f + 1 >= nr);
            d.insert_temp(id, nr);
            !seen
        });
        if fresh {
            egui::Popup::close_all(ctx);
        }
        // Over every other floating thing, except a drop-down opened from inside it.
        if !egui::Popup::is_any_open(ctx) {
            ctx.move_to_top(layer);
        }
        note_open(ctx);
        let p = pal();
        let frame = Frame::window(&ctx.global_style()).inner_margin(Margin::same(16));
        let mut shut = false;
        let r = egui::Modal::new(id).area(area).frame(frame).backdrop_color(Color32::from_black_alpha(110)).show(ctx, |ui| {
            if let Some(w) = width {
                ui.set_width(w);
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new(&title).strong().size(15.0).color(p.text));
                if open.is_some() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(egui::Button::new(RichText::new("\u{d7}").size(16.0)).frame(false)).on_hover_text("Close (Escape)").clicked() {
                            shut = true;
                        }
                    });
                }
            });
            ui.add_space(6.0);
            add(ui)
        });
        if let Some(open) = open {
            if shut || (r.is_top_modal && !r.any_popup_open && ctx.input(|i| i.key_pressed(egui::Key::Escape))) {
                *open = false;
            }
        }
        Some(r.inner)
    }
}

fn flag() -> Id {
    Id::NULL.with("modal open")
}

fn note_open(ctx: &Context) {
    let nr = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| d.insert_temp(flag(), nr));
}

/// Whether a modal box was up this frame or the last: the keys, the pen and the clay leave everything alone while one is.
pub fn is_open(ctx: &Context) -> bool {
    let nr = ctx.cumulative_frame_nr();
    ctx.data(|d| d.get_temp::<u64>(flag())).is_some_and(|f| f + 1 >= nr)
}
