//! **File > Open recent**: the last ten files, each with a small picture of the view it was saved with, greyed when the file has
//! gone and with a cross to take it off. What a row shows is read on a worker when the menu opens (`recent::peek`), so the menu
//! never waits on a slow drive; until it answers a row shows its name alone.

use crate::theme::Menus as _;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use egui::{Align2, Context, Sense, Stroke, TextureHandle, Vec2};

use super::BarroApp;
use super::files::After;
use crate::recent::{self, Peek};
use crate::theme::{self, pal};

const ROW_W: f32 = 330.0;
const ROW_H: f32 = 40.0;
/// The picture beside each name, and the larger one in the card that opens over a row.
const SMALL: Vec2 = Vec2::new(44.0, 32.0);
const LARGE_W: f32 = 220.0;
/// How long what the worker found is trusted before the next time the menu opens looks again.
const FRESH: Duration = Duration::from_secs(4);

/// What the menu knows of a file the worker has looked at.
struct Known {
    present: bool,
    tris: Option<u64>,
    saved: Option<u64>,
    thumb: Option<TextureHandle>,
    /// Width over height of the picture.
    aspect: f32,
}

#[derive(Default)]
pub struct RecentUi {
    pub list: recent::Recent,
    known: HashMap<PathBuf, Known>,
    asked: Option<Instant>,
    answers: Option<Receiver<(PathBuf, Peek)>>,
}

impl RecentUi {
    pub fn new() -> RecentUi {
        RecentUi { list: recent::Recent::load(), ..Default::default() }
    }

    /// The menu is open: asks the worker to look at each file again if it hasn't lately, and takes in what it has found.
    fn refresh(&mut self, ctx: &Context) {
        if self.asked.is_none_or(|t| t.elapsed() > FRESH) && self.answers.is_none() && !self.list.is_empty() {
            let paths: Vec<PathBuf> = self.list.items().iter().map(|i| i.path.clone()).collect();
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                for p in paths {
                    let peek = recent::peek(&p);
                    if tx.send((p, peek)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
            self.answers = Some(rx);
            self.asked = Some(Instant::now());
        }
        let mut done = false;
        if let Some(rx) = &self.answers {
            loop {
                match rx.try_recv() {
                    Ok((path, peek)) => {
                        let thumb = peek.thumb.map(|(w, h, rgba)| (w, h, ctx.load_texture(format!("recent {}", path.display()), egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba), egui::TextureOptions::LINEAR)));
                        let aspect = thumb.as_ref().map_or(1.33, |t| t.0 as f32 / t.1.max(1) as f32);
                        self.known.insert(path, Known { present: peek.present, tris: peek.tris, saved: peek.saved, thumb: thumb.map(|t| t.2), aspect });
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        done = true;
                        break;
                    }
                }
            }
        }
        if done {
            self.answers = None;
        }
    }
}

/// The words for where a file is: its folder's name, then the one above it.
fn where_is(path: &Path) -> String {
    let mut parts: Vec<String> = path.parent().into_iter().flat_map(|p| p.components().rev()).take(2).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    parts.reverse();
    parts.join("/")
}

impl BarroApp {
    /// The **Open recent** submenu.
    pub(super) fn recent_menu(&mut self, ui: &mut egui::Ui, idle: bool) {
        let ctx = ui.ctx().clone();
        let empty = self.files.recent.list.is_empty();
        let r = ui.add_enabled_ui(!empty, |ui| ui.menu("Open recent", |ui| self.recent_rows(ui, &ctx, idle)));
        if empty {
            r.response.on_disabled_hover_text("Files you open or save are listed here, the last ten");
        }
    }

    fn recent_rows(&mut self, ui: &mut egui::Ui, ctx: &Context, idle: bool) {
        self.files.recent.refresh(ctx);
        ui.set_min_width(ROW_W);
        let p = pal();
        let (mut open, mut remove) = (None, None);
        let now = crate::update::now_secs();
        for item in self.files.recent.list.items() {
            let known = self.files.recent.known.get(&item.path);
            // Until the worker answers, a file is taken to be there.
            let present = known.is_none_or(|k| k.present);
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ROW_W, ROW_H), Sense::click());
            let cross = egui::Rect::from_center_size(rect.right_center() - Vec2::new(14.0, 0.0), Vec2::splat(20.0));
            let on_cross = ui.rect_contains_pointer(cross);
            let live = idle && present;
            if ui.is_rect_visible(rect) {
                let painter = ui.painter();
                if resp.hovered() && !on_cross && live {
                    painter.rect_filled(rect, 6.0, p.hover);
                }
                let frame = egui::Rect::from_min_size(rect.left_center() - Vec2::new(-6.0, SMALL.y / 2.0), SMALL);
                painter.rect_filled(frame, 4.0, p.track);
                match known.and_then(|k| k.thumb.as_ref()) {
                    Some(t) => {
                        let tint = if present { egui::Color32::WHITE } else { egui::Color32::from_white_alpha(70) };
                        painter.image(t.id(), fit(frame, known.map_or(1.33, |k| k.aspect)), egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), tint);
                    }
                    None => {
                        // No picture: the file's kind in the frame.
                        let ext = item.path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
                        painter.text(frame.center(), Align2::CENTER_CENTER, ext, theme::mono(10.0), p.text_3);
                    }
                }
                let ink = if present { p.text } else { p.text_3 };
                let name = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let left = rect.left() + SMALL.x + 18.0;
                painter.text(egui::pos2(left, rect.top() + 12.0), Align2::LEFT_CENTER, name, theme::medium(13.0), ink);
                let line = if present { where_is(&item.path) } else { format!("{} (not found)", where_is(&item.path)) };
                painter.text(egui::pos2(left, rect.top() + 28.0), Align2::LEFT_CENTER, line, theme::mono(10.5), if present { p.text_3 } else { p.warn });
                // The cross that takes it off the list.
                if resp.hovered() || !present {
                    let (c, d) = (cross.center(), 3.5);
                    let s = Stroke::new(1.5, if on_cross { p.text } else { p.text_3 });
                    painter.line_segment([c + Vec2::new(-d, -d), c + Vec2::new(d, d)], s);
                    painter.line_segment([c + Vec2::new(-d, d), c + Vec2::new(d, -d)], s);
                }
            }
            if on_cross {
                egui::Tooltip::always_open(ctx.clone(), ui.layer_id(), resp.id.with("x"), egui::PopupAnchor::Pointer).show(|ui| {
                    ui.label("Take it off the list (the file stays where it is)");
                });
            } else if resp.hovered() {
                let tip = resp.clone();
                tip.on_hover_ui(|ui| {
                    ui.set_max_width(LARGE_W + 16.0);
                    match known.and_then(|k| k.thumb.as_ref()) {
                        Some(t) => {
                            let aspect = known.map_or(1.33, |k| k.aspect);
                            ui.add(egui::Image::new((t.id(), Vec2::new(LARGE_W, LARGE_W / aspect))).corner_radius(4));
                        }
                        None if present && known.is_some() => {
                            ui.label(egui::RichText::new("No picture saved with this one").color(p.text_3));
                        }
                        None => {}
                    }
                    ui.label(egui::RichText::new(item.path.to_string_lossy()).font(theme::mono(10.5)).color(p.text_2));
                    let mut facts = Vec::new();
                    if let Some(t) = known.and_then(|k| k.tris) {
                        facts.push(format!("{} triangles", crate::io::group_digits(t as usize)));
                    }
                    if let Some(s) = known.and_then(|k| k.saved) {
                        facts.push(format!("saved {}", super::files::ago(now.saturating_sub(s))));
                    } else {
                        facts.push(format!("last used {}", super::files::ago(now.saturating_sub(item.at))));
                    }
                    ui.label(egui::RichText::new(facts.join(", ")).font(theme::medium(12.0)).color(p.text));
                    if !present {
                        ui.label(egui::RichText::new("This file isn't there now. It stays in the list in case its drive comes back").color(p.warn));
                    }
                });
            }
            if resp.clicked() {
                if on_cross {
                    remove = Some(item.path.clone());
                } else if live {
                    open = Some(item.path.clone());
                }
            }
        }
        ui.separator();
        if ui.button("Clear the list").on_hover_text("Forget all of them (no file is deleted)").clicked() {
            self.files.recent.list.clear();
            self.files.recent.known.clear();
            ui.close();
        }
        if let Some(path) = remove {
            self.files.recent.list.remove(&path);
            self.files.recent.known.remove(&path);
        }
        if let Some(path) = open {
            self.replace_with(ctx, After::OpenPath(path));
            ui.close();
        }
    }
}

/// The largest rectangle of the given width over height that fits in `frame`, centred.
fn fit(frame: egui::Rect, aspect: f32) -> egui::Rect {
    let (fw, fh) = (frame.width(), frame.height());
    let size = if fw / fh > aspect { Vec2::new(fh * aspect, fh) } else { Vec2::new(fw, fw / aspect) };
    egui::Rect::from_center_size(frame.center(), size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_fitted_inside_its_frame_without_squashing() {
        let frame = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), Vec2::new(44.0, 32.0));
        let wide = fit(frame, 2.0);
        assert!((wide.width() / wide.height() - 2.0).abs() < 1e-4 && frame.contains_rect(wide) && wide.width() == 44.0);
        let tall = fit(frame, 0.5);
        assert!((tall.width() / tall.height() - 0.5).abs() < 1e-4 && frame.contains_rect(tall) && tall.height() == 32.0);
        assert_eq!(fit(frame, 44.0 / 32.0), frame);
    }

    #[test]
    fn where_a_file_is_names_its_folder_and_the_one_above() {
        assert_eq!(where_is(Path::new("/home/me/models/horse.barro")), "me/models");
        assert_eq!(where_is(Path::new("/horse.barro")), "/");
        assert_eq!(where_is(Path::new("horse.barro")), "");
    }
}
