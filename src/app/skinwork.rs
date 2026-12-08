//! The window's side of a painted model (`skin.rs`): which skins the card is shown, the question before something that would drop the painting,
//! and the note when something has.
//!
//! A stroke only moves points, so the painting stays on the clay through any amount of sculpting. A remesh, a decimate, a split and dynamic topology make
//! new triangles, and the painting is laid on the old ones; Barro asks before it lets go of it (all but dynamic topology can keep it). A cut keeps it
//! without asking, and so does a level step: it is the same surface cut finer or joined again, so the UVs come across and the maps are the same maps
//! (`skincarry.rs`). Whatever else makes new triangles, a note says it let the painting go.

use egui::{Context, RichText};

use super::BarroApp;
use crate::renderer::painted::Painted;
use crate::theme::pal;

/// What is waiting on the answer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pending {
    Remesh,
    Decimate,
    Retopo,
    Dyntopo,
    /// Splitting a face set off as an object of its own.
    Split(u16),
    /// Cutting the model into parts that fit the printer.
    SplitFit,
}

impl Pending {
    fn name(self) -> &'static str {
        match self {
            Pending::Remesh => "Remesh",
            Pending::Decimate => "Decimate",
            Pending::Retopo => "Quad retopology",
            Pending::Dyntopo => "Dynamic topology",
            Pending::Split(_) => "Split off",
            Pending::SplitFit => "Split to fit",
        }
    }

    /// Whether the painting can be laid on what it makes (dynamic topology changes the triangles stroke by stroke, so it can't).
    fn can_keep(self) -> bool {
        self != Pending::Dyntopo
    }

    fn does(self) -> &'static str {
        match self {
            Pending::Remesh => "builds the whole model again from new triangles",
            Pending::Decimate => "joins triangles together",
            Pending::Retopo => "builds the whole model again as quads",
            Pending::Dyntopo => "adds and takes away triangles under the brush",
            Pending::Split(_) => "makes two meshes of the model",
            Pending::SplitFit => "cuts the model into parts, each with cut faces and connectors of its own",
        }
    }
}

/// What the answer was.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Choice {
    /// Lay the painting on the new triangles (`rebake.rs`).
    Keep,
    /// Let it go; undo brings it back (`history::MeshData::skin`).
    Drop,
}

#[derive(Default)]
pub struct SkinWork {
    asking: Option<Pending>,
    /// The answer, until the step it was for asks for it.
    choice: Option<Choice>,
    /// What the step now starting was told.
    told: Option<Choice>,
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
        self.skinwork.told = None;
        if self.mesh.skin().is_none() {
            return false;
        }
        if let Some(c) = self.skinwork.choice.take() {
            self.skinwork.told = Some(c);
            return false;
        }
        self.skinwork.asking = Some(what);
        true
    }

    /// For the bench, which starts a step without the question: `BARRO_BENCH_REBAKE=1` has it keep the painting, as the answer would.
    pub(super) fn painting_keep_for_bench(&mut self) {
        if std::env::var_os("BARRO_BENCH_REBAKE").is_some() && self.mesh.skin().is_some() {
            self.skinwork.told = Some(Choice::Keep);
        }
    }

    /// For the captures: the answer is Keep before the question is put, as it would be after a click on the button. `BARRO_PAINT_ANSWER=drop` answers Drop
    /// instead, and `ask` leaves the question to be put and shot.
    pub(super) fn painting_choose_for_bench(&mut self) {
        if self.mesh.skin().is_none() {
            return;
        }
        self.skinwork.choice = match std::env::var("BARRO_PAINT_ANSWER").as_deref() {
            Ok("drop") => Some(Choice::Drop),
            Ok("ask") => None,
            _ => Some(Choice::Keep),
        };
    }

    /// The painting to lay on the new triangles, when the answer was to keep it (a step that makes new ones asks for it as it starts).
    pub(super) fn painting_kept(&mut self) -> Option<std::sync::Arc<crate::skin::Skin>> {
        let keep = self.skinwork.told.take() == Some(Choice::Keep);
        keep.then(|| self.mesh.skin().cloned()).flatten()
    }

    /// Every frame: the question, if it is asked, and the note when the object in hand has lost its painting some other way.
    pub(super) fn painting_frame(&mut self, ctx: &Context) {
        let now = self.mesh.skin().map(|s| s.id);
        // The skin is still on the mesh but the triangles it was made for are gone (something that makes new triangles and doesn't carry the painting across).
        if let (Some(was), None) = (self.skinwork.seen, now)
            && self.mesh.skin.as_ref().is_some_and(|s| s.id == was)
        {
            self.mesh.skin = None;
            self.files.say("The painting was let go: that made new triangles, and the painting is laid on the ones the model had. Undo brings it back with the clay");
        }
        self.skinwork.seen = now;
        let Some(what) = self.skinwork.asking else { return };
        let mut answer: Option<Option<Choice>> = None;
        crate::modal::Modal::new(format!("{} and the painting", what.name())).show(ctx, |ui| {
            ui.set_max_width(400.0);
            ui.label(format!("This model came painted, and the painting is laid on the triangles it has now. {} {}.", what.name(), what.does()));
            if !what.can_keep() {
                ui.label("Triangles change under every stroke, so there is nothing to lay the painting on, and the model goes on as plain clay.");
            } else if what == Pending::SplitFit {
                ui.label("Keep the painting bakes each part its own painting from the old one, onto a map the size it needs, so the parts look as the model did and a small part doesn't carry the whole model's maps. It takes a moment on a big model.");
            } else if matches!(what, Pending::Split(_)) {
                ui.label("Keep the painting leaves each part the UVs it had, so the model looks as it did and the maps are shared. A small piece gets maps of its own, baked at the size it needs, so it doesn't carry the whole model's.");
            } else {
                ui.label("Keep the painting gives the new triangles their own UVs and paints them from the old ones, so the model looks as it did. It takes a moment on a big model, and the maps come out about as sharp as they went in.");
            }
            ui.label(RichText::new("Either way, undo brings the painting back with the clay.").color(pal().text_2));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if what.can_keep() && ui.button("Keep the painting").clicked() {
                    answer = Some(Some(Choice::Keep));
                }
                if ui.button("Drop the painting").clicked() {
                    answer = Some(Some(Choice::Drop));
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(None);
                }
            });
        });
        let Some(chosen) = answer else { return };
        self.skinwork.asking = None;
        if let Some(choice) = chosen {
            self.skinwork.choice = Some(choice);
            match what {
                Pending::Remesh => self.remesh_ask(ctx),
                Pending::Decimate => self.decimate_ask(ctx),
                Pending::Retopo => self.retopo_ask(ctx),
                Pending::Dyntopo => self.dyntopo_set(true),
                Pending::Split(set) => self.split_start(ctx, set),
                Pending::SplitFit => self.splitfit_split(ctx),
            }
        }
    }
}
