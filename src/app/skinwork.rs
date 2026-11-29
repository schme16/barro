//! The window's side of a painted model (`skin.rs`): which skins the card is shown, the question before something that would drop the painting,
//! and the note when something has.
//!
//! A stroke only moves points, so the painting stays on the clay through any amount of sculpting. A remesh, a decimate and dynamic topology make
//! new triangles, and the painting is laid on the old ones; Barro asks before it lets go of it, and says what a later change did (a cut, a split or a
//! level step does the same without asking).

use egui::{Align2, Context, RichText};

use super::BarroApp;
use crate::renderer::painted::Painted;
use crate::theme::pal;

/// What is waiting on the answer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pending {
    Remesh,
    Decimate,
    Dyntopo,
}

impl Pending {
    fn name(self) -> &'static str {
        match self {
            Pending::Remesh => "Remesh",
            Pending::Decimate => "Decimate",
            Pending::Dyntopo => "Dynamic topology",
        }
    }

    fn does(self) -> &'static str {
        match self {
            Pending::Remesh => "builds the whole model again from new triangles",
            Pending::Decimate => "joins triangles together",
            Pending::Dyntopo => "adds and takes away triangles under the brush",
        }
    }
}

#[derive(Default)]
pub struct SkinWork {
    asking: Option<Pending>,
    /// The answer was to let the painting go: the step goes on once, and its undo carries the painting (`history::MeshData::skin`).
    let_go: bool,
    /// The painting the object in hand had when last looked at, to tell when it has gone.
    seen: Option<u64>,
}

impl BarroApp {
    /// What the card is told of every object's painting each frame.
    pub(super) fn painted_list(&self) -> Vec<Painted> {
        (0..self.objs.len())
            .filter_map(|i| {
                let mesh = self.mesh_of_object(i);
                let skin = mesh.skin()?.clone();
                Some(Painted { id: (i != self.objs.active).then(|| self.objs.list[i].id), skin, hidden: mesh.hide.bits().clone() })
            })
            .collect()
    }

    /// Before something that makes new triangles: with no painting on the object in hand it goes on (false); with one, the question is put and this
    /// says to stop (true). The answer carries it on.
    pub(super) fn painting_ask(&mut self, what: Pending) -> bool {
        if self.mesh.skin().is_none() || std::mem::take(&mut self.skinwork.let_go) {
            return false;
        }
        self.skinwork.asking = Some(what);
        true
    }

    /// Every frame: the question, if it is asked, and the note when the object in hand has lost its painting some other way.
    pub(super) fn painting_frame(&mut self, ctx: &Context) {
        let now = self.mesh.skin().map(|s| s.id);
        // The skin is still on the mesh but the triangles it was made for are gone (a cut, a split or a level step, which don't ask first).
        if let (Some(was), None) = (self.skinwork.seen, now)
            && self.mesh.skin.as_ref().is_some_and(|s| s.id == was)
        {
            self.mesh.skin = None;
            self.files.say("The painting was let go: that made new triangles, and the painting is laid on the ones the model had. Undo brings it back with the clay");
        }
        self.skinwork.seen = now;
        let Some(what) = self.skinwork.asking else { return };
        let mut answer = None;
        egui::Window::new(format!("{} drops the painting", what.name())).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_max_width(380.0);
            ui.label(format!("This model came painted, and the painting is laid on the triangles it has now. {} {}, so there would be nothing left to lay it on, and the model goes on as plain clay.", what.name(), what.does()));
            ui.label(RichText::new("Undo brings the painting back with the clay.").color(pal().text_2));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(format!("{} and drop the painting", what.name())).clicked() {
                    answer = Some(true);
                }
                if ui.button("Keep the painting").clicked() {
                    answer = Some(false);
                }
            });
        });
        let Some(go) = answer else { return };
        self.skinwork.asking = None;
        if go {
            self.skinwork.let_go = true;
            match what {
                Pending::Remesh => self.remesh_ask(ctx),
                Pending::Decimate => self.decimate_ask(ctx),
                Pending::Dyntopo => self.dyntopo_set(true),
            }
        }
    }
}
