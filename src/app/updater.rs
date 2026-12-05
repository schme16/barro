//! The update question and its progress, on the window's side. `crate::update` does the work on
//! worker threads; this polls them once a frame (a `try_recv`, nothing more), so the view never
//! waits on the network, and asks you before anything is downloaded or replaced.
//!
//! Automatic checks are quiet: offline, rate limited or nothing newer, you see nothing. Only an
//! answer you asked for (File > Check for updates now) says so when there's nothing to report.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use egui::{Align2, Context, RichText};

use super::BarroApp;
use super::files::After;
use crate::theme::{self, pal};
use crate::update::{self, CheckError, Dismissed, Env, Prefs, Release, Shared, Stage, Target};

/// How long after the window opens the first check waits, so it never competes with starting up.
const FIRST_CHECK_AFTER: Duration = Duration::from_secs(5);

enum Phase {
    Idle,
    /// The question is on screen.
    Asking,
    Working { shared: Arc<Shared>, done: Receiver<anyhow::Result<()>> },
    /// A failure, said plainly and kept until you've read it.
    Failed(String),
}

pub struct Updater {
    on: bool,
    prefs: Prefs,
    /// A check on its way, and whether you asked for it.
    checking: Option<(Receiver<Result<Option<Release>, CheckError>>, bool)>,
    /// The newest release this run has seen, if it's newer than this one.
    latest: Option<Release>,
    phase: Phase,
    /// The new build's in place: the version, and what to start for the restart.
    installed: Option<(String, Target)>,
    installed_open: bool,
    note: Option<(String, Instant)>,
}

impl Updater {
    pub fn new(on: bool) -> Updater {
        Updater { on, prefs: if on { Prefs::load() } else { Prefs::default() }, checking: None, latest: None, phase: Phase::Idle, installed: None, installed_open: false, note: None }
    }
}

impl BarroApp {
    /// Once, as the window opens: tidies up after the last update and, if it's been a day, checks in a few seconds.
    pub fn update_start(&mut self, ctx: &Context) {
        if !self.updater.on {
            return;
        }
        std::thread::spawn(update::tidy_after_update);
        if self.updater.prefs.due(update::now_secs()) {
            self.start_check(ctx, false);
        } else {
            log::info!("update check: not due yet");
        }
    }

    fn start_check(&mut self, ctx: &Context, manual: bool) {
        if self.updater.checking.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        self.updater.checking = Some((rx, manual));
        std::thread::spawn(move || {
            if !manual {
                std::thread::sleep(FIRST_CHECK_AFTER);
            }
            let result = update::check(&Env::from_process());
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    /// The day's check is done: not asked again for 24 hours.
    fn stamp_check(&mut self) {
        self.updater.prefs.last_check = update::now_secs();
        self.updater.prefs.save();
    }

    fn update_note(&mut self, text: impl Into<String>) {
        self.updater.note = Some((text.into(), Instant::now()));
    }

    /// Called every frame from `ui`.
    pub fn update_frame(&mut self, ctx: &Context) {
        if !self.updater.on {
            return;
        }
        self.poll_check(ctx);
        self.poll_install();
        let p = pal();
        let current = update::Version::current();
        // The question waits until nothing else is asking and no stroke is in flight.
        let quiet = !self.files.modal() && self.active.is_none();

        if matches!(self.updater.phase, Phase::Asking) && quiet {
            if let Some(release) = self.updater.latest.clone() {
                let mut choice = None;
                egui::Window::new(format!("Barro {} is out", release.version.text())).collapsible(false).resizable(false).anchor(Align2::RIGHT_TOP, [-16.0 - crate::layout::right_in(ctx), self.right_stack + 8.0]).show(ctx, |ui| {
                    ui.set_max_width(380.0);
                    ui.label(RichText::new(format!("You have {}.", current.text())).color(p.text_2));
                    if !release.notes.is_empty() {
                        ui.add_space(6.0);
                        egui::ScrollArea::vertical().max_height(130.0).show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(&release.notes).size(12.5).color(p.text)).wrap());
                        });
                    }
                    ui.add_space(4.0);
                    ui.hyperlink_to("Read the notes on GitHub", &release.page);
                    ui.add_space(8.0);
                    if release.plan.is_some() {
                        ui.label(RichText::new("Barro downloads it, checks it and swaps it in. Your work isn't touched, and you pick when to restart.").color(p.text_2));
                    } else {
                        ui.label(RichText::new("Barro can't swap this one in by itself here, so it's yours to download.").color(p.text_2));
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if release.plan.is_some() {
                            if ui.add(egui::Button::new(RichText::new("Update now").color(p.on_accent)).fill(p.accent)).clicked() {
                                choice = Some(0);
                            }
                        } else if ui.add(egui::Button::new(RichText::new("Open the download page").color(p.on_accent)).fill(p.accent)).clicked() {
                            choice = Some(3);
                        }
                        if ui.button("Not now").on_hover_text("Barro won't ask about this version again. It stays in the File menu.").clicked() {
                            choice = Some(1);
                        }
                        if ui.button("Skip this version").on_hover_text("Barro won't mention this version at all, and asks again when a newer one comes out").clicked() {
                            choice = Some(2);
                        }
                    });
                });
                if let Some(c) = choice {
                    let version = release.version.text().to_string();
                    match c {
                        0 => self.begin_install(ctx, &release),
                        3 => {
                            ctx.open_url(egui::OpenUrl::new_tab(&release.page));
                            self.updater.phase = Phase::Idle;
                        }
                        _ => self.updater.phase = Phase::Idle,
                    }
                    self.updater.prefs.dismissed = Some(Dismissed { version, skipped: c == 2 });
                    self.stamp_check();
                }
            } else {
                self.updater.phase = Phase::Idle;
            }
        }

        if let Phase::Working { shared, .. } = &self.updater.phase {
            let version = self.updater.latest.as_ref().map_or(String::new(), |r| r.version.text().to_string());
            let done = shared.done.load(Ordering::Relaxed) as f32;
            let total = shared.total.load(Ordering::Relaxed).max(1) as f32;
            let (text, fraction) = match shared.stage() {
                Stage::Downloading => (format!("Downloading: {:.1} of {:.1} MB", done / 1e6, total / 1e6), done / total),
                Stage::Checking => ("Checking it against its checksum".to_string(), 1.0),
                Stage::Installing => ("Putting it in place".to_string(), 1.0),
            };
            let cancellable = shared.cancellable();
            let mut cancel = false;
            egui::Window::new(format!("Updating Barro to {version}")).collapsible(false).resizable(false).anchor(Align2::RIGHT_BOTTOM, [-16.0 - crate::layout::right_in(ctx), -44.0]).show(ctx, |ui| {
                ui.set_width(320.0);
                ui.label(RichText::new(text).color(p.text));
                ui.add_space(6.0);
                ui.add(egui::ProgressBar::new(fraction).desired_height(8.0));
                ui.add_space(8.0);
                cancel = ui.add_enabled(cancellable, egui::Button::new("Cancel")).on_hover_text("Stops the download. Barro stays as it is.").clicked();
            });
            if cancel {
                shared.cancel.store(true, Ordering::Relaxed);
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        if self.updater.installed_open && quiet {
            let version = self.updater.installed.as_ref().map_or(String::new(), |i| i.0.clone());
            let mut choice = None;
            egui::Window::new(format!("Barro {version} is in place")).collapsible(false).resizable(false).anchor(Align2::RIGHT_BOTTOM, [-16.0 - crate::layout::right_in(ctx), -44.0]).show(ctx, |ui| {
                ui.set_max_width(340.0);
                ui.label(RichText::new("Restart to start using it. If you have changes that aren't saved, Barro asks about them first.").color(p.text));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(RichText::new("Restart now").color(p.on_accent)).fill(p.accent)).clicked() {
                        choice = Some(true);
                    }
                    if ui.button("Later").on_hover_text("It's in the File menu when you're ready").clicked() {
                        choice = Some(false);
                    }
                });
            });
            match choice {
                Some(true) => {
                    self.updater.installed_open = false;
                    self.replace_with(ctx, After::Restart);
                }
                Some(false) => self.updater.installed_open = false,
                None => {}
            }
        }

        if let Phase::Failed(text) = &self.updater.phase {
            let text = text.clone();
            let page = self.updater.latest.as_ref().map_or(update::RELEASES_PAGE.to_string(), |r| r.page.clone());
            let mut close = false;
            crate::modal::Modal::new("The update didn't work").show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(text);
                ui.add_space(4.0);
                ui.label(RichText::new("Barro is as it was, and your work is untouched.").color(p.text_2));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    close = ui.button("OK").clicked();
                    ui.hyperlink_to("Download it from GitHub", page);
                });
            });
            if close {
                self.updater.phase = Phase::Idle;
            }
        }

        if let Some((text, at)) = &self.updater.note {
            if at.elapsed() < Duration::from_secs(6) {
                ctx.request_repaint_after(Duration::from_secs(6).saturating_sub(at.elapsed()) + Duration::from_millis(50));
                crate::layout::note(ctx, egui::Area::new(egui::Id::unique("update note")), -84.0).interactable(false).show(ctx, |ui| {
                    egui::Frame::new().fill(p.panel).stroke(egui::Stroke::new(1.0, p.panel_line)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(text).font(theme::medium(13.0)).color(p.text)).extend());
                    });
                });
            } else {
                self.updater.note = None;
            }
        }
    }

    fn poll_check(&mut self, ctx: &Context) {
        let Some((rx, manual)) = &self.updater.checking else { return };
        let manual = *manual;
        let Ok(result) = rx.try_recv() else { return };
        self.updater.checking = None;
        match result {
            Ok(Some(release)) => {
                let ask = manual || self.updater.prefs.should_ask(&release.version);
                log::info!("update check: {} is out (asking: {ask})", release.version.text());
                self.updater.latest = Some(release);
                if ask && matches!(self.updater.phase, Phase::Idle) {
                    self.updater.phase = Phase::Asking;
                    // The check's stamp waits for your answer, so closing Barro first means being asked next time.
                    ctx.request_repaint();
                } else {
                    self.stamp_check();
                }
            }
            Ok(None) => {
                log::info!("update check: up to date");
                self.updater.latest = None;
                self.stamp_check();
                if manual {
                    self.update_note(format!("Barro {} is the newest.", update::Version::current().text()));
                }
            }
            Err(e) => {
                log::info!("update check: {e}");
                // Rate limited or odd answers count as today's check; no answer at all tries again at the next start.
                if !matches!(e, CheckError::Offline(_)) {
                    self.stamp_check();
                }
                if manual {
                    self.update_note(format!("Couldn't check for updates: {e}."));
                }
            }
        }
    }

    fn begin_install(&mut self, ctx: &Context, release: &Release) {
        let (tx, rx) = channel();
        let shared = Arc::new(Shared::default());
        let (worker, ctx, release) = (shared.clone(), ctx.clone(), release.clone());
        self.updater.phase = Phase::Working { shared, done: rx };
        std::thread::spawn(move || {
            let result = update::install(&Env::from_process(), &release, &worker);
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn poll_install(&mut self) {
        let Phase::Working { done, .. } = &self.updater.phase else { return };
        let Ok(result) = done.try_recv() else { return };
        self.updater.phase = Phase::Idle;
        let Some(release) = self.updater.latest.clone() else { return };
        match result {
            Ok(()) => {
                log::info!("update: {} is in place", release.version.text());
                if let Some(plan) = release.plan {
                    self.updater.installed = Some((release.version.text().to_string(), plan.target));
                    self.updater.installed_open = true;
                }
            }
            Err(e) if e.downcast_ref::<update::Cancelled>().is_some() => self.update_note("Update cancelled. Barro is as it was."),
            Err(e) => {
                log::warn!("update failed: {e:#}");
                self.updater.phase = Phase::Failed(format!("{e:#}"));
            }
        }
    }

    /// Starts the new build, for the restart. True when it's running and this one can close.
    pub fn update_restart(&mut self) -> bool {
        let Some((_, target)) = &self.updater.installed else { return false };
        match update::restart(target) {
            Ok(()) => true,
            Err(e) => {
                log::warn!("restart failed: {e:#}");
                self.updater.phase = Phase::Failed(format!("{e:#}. Start Barro again by hand to use the new version."));
                false
            }
        }
    }

    /// The bottom of the **File** menu: the update, the check, and the setting.
    pub fn update_menu(&mut self, ui: &mut egui::Ui) {
        if !self.updater.on {
            return;
        }
        let ctx = ui.ctx().clone();
        ui.separator();
        if let Some((version, _)) = self.updater.installed.clone() {
            if ui.button(format!("Restart to finish updating to {version}")).clicked() {
                self.replace_with(&ctx, After::Restart);
                ui.close();
            }
        } else if let Some(release) = self.updater.latest.clone().filter(|r| !self.updater.prefs.skipped(&r.version)) {
            let idle = matches!(self.updater.phase, Phase::Idle);
            if ui.add_enabled(idle, egui::Button::new(format!("Update to {}...", release.version.text()))).clicked() {
                self.updater.phase = Phase::Asking;
                ui.close();
            }
        }
        let free = self.updater.checking.is_none() && matches!(self.updater.phase, Phase::Idle);
        if ui.add_enabled(free, egui::Button::new("Check for updates now")).clicked() {
            self.start_check(&ctx, true);
            ui.close();
        }
        let mut on = self.updater.prefs.check;
        if ui.checkbox(&mut on, "Check for updates by itself").on_hover_text("Once a day, a few seconds after Barro starts. It only asks GitHub for the newest release.").changed() {
            self.updater.prefs.check = on;
            self.updater.prefs.save();
        }
    }
}
