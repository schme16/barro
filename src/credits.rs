//! The credits: the models and files Barro ships that someone else made, and what each one's licence asks. The window under **Help > Credits**
//! shows them, and a starter whose licence asks for a credit says so in its menu tooltip too (`starters.rs`). The same facts, with the file
//! hashes and what was changed, are in `assets/starters/LICENCE.md`. GPU-free.

use egui::{RichText, Vec2};

use crate::theme::{self, pal};

/// One work that ships with Barro and isn't ours.
pub struct Credit {
    pub title: &'static str,
    pub author: &'static str,
    /// Where it came from.
    pub url: &'static str,
    /// The licence's name, and where its text is.
    pub licence: &'static str,
    pub licence_url: &'static str,
    /// What Barro uses it for, in a line.
    pub used_for: &'static str,
    /// Whether the licence asks for a credit (CC BY does; CC0 doesn't, but they're named all the same).
    pub required: bool,
}

pub const CREDITS: [Credit; 4] = [
    Credit {
        title: "Cat 3D Model (FREE)",
        author: "Empire (@empire2ofearth)",
        url: "https://sketchfab.com/3d-models/cat-3d-model-free-0db8c53b5b3d474b8a7c90e2350994f6",
        licence: "CC BY 4.0",
        licence_url: "http://creativecommons.org/licenses/by/4.0/",
        used_for: "the Cat starter (welded into one skin, cut on the middle and mirrored, sized, given face sets; the texture isn't used)",
        required: true,
    },
    Credit {
        title: "Human Base Meshes",
        author: "the Blender Studio and its community (Dan Ulrich, Julien Kaspar, Paul Kotelevets)",
        url: "https://www.blender.org/download/demo-files/",
        licence: "CC0",
        licence_url: "https://creativecommons.org/publicdomain/zero/1.0/",
        used_for: "the Male, Female, Child, Head and Hand starters",
        required: false,
    },
    Credit {
        title: "Ultimate Animated Animals (the husky)",
        author: "Quaternius",
        url: "https://poly.pizza/m/wcWiuEqwzq",
        licence: "CC0",
        licence_url: "https://creativecommons.org/publicdomain/zero/1.0/",
        used_for: "the Dog starter (smoothed three levels)",
        required: false,
    },
    Credit {
        title: "Bird",
        author: "Isa Lousberg",
        url: "https://poly.pizza/m/5gurZ5QVlE",
        licence: "CC0",
        licence_url: "https://creativecommons.org/publicdomain/zero/1.0/",
        used_for: "the Bird starter (its loose shells rebuilt as one skin)",
        required: false,
    },
];

impl Credit {
    /// The one line a tooltip carries: title, author and licence.
    pub fn line(&self) -> String {
        format!("\"{}\" by {}, {}", self.title, self.author, self.licence)
    }
}

/// The Credits window's state.
#[derive(Default)]
pub struct Panel {
    pub open: bool,
}

impl Panel {
    /// The window: each work with its maker, where it came from and its licence, the ones that ask for a credit first.
    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        let mut open = true;
        egui::Window::new("Credits").open(&mut open).collapsible(false).resizable(false).default_width(560.0).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            ui.label(RichText::new("Barro's starter models were made by other people. The ones whose licence asks for a credit come first.").font(theme::medium(11.5)).color(pal().text_2));
            for c in CREDITS.iter() {
                ui.separator();
                ui.label(RichText::new(format!("\"{}\" by {}", c.title, c.author)).font(theme::semibold(13.0)).color(pal().text));
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(RichText::new(format!("Used for {}.", c.used_for)).font(theme::medium(11.5)).color(pal().text_2));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.hyperlink_to("Where it came from", c.url);
                    ui.label(RichText::new("under").font(theme::medium(11.5)).color(pal().text_3));
                    ui.hyperlink_to(c.licence, c.licence_url);
                    if c.required {
                        ui.label(RichText::new("(you may use it, even commercially, as long as the maker is credited)").font(theme::medium(11.5)).color(pal().text_3));
                    }
                });
            }
            ui.separator();
            ui.label(RichText::new("Where each one came from, what was changed and the file hashes are in assets/starters/LICENCE.md.").font(theme::medium(11.0)).color(pal().text_3));
        });
        self.open = open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_credits_that_are_asked_for_come_first_and_name_the_maker_and_the_licence() {
        let first_free = CREDITS.iter().position(|c| !c.required).unwrap_or(CREDITS.len());
        assert!(CREDITS[..first_free].len() >= 1 && CREDITS[first_free..].iter().all(|c| !c.required));
        for c in CREDITS.iter() {
            assert!(c.url.starts_with("http") && c.licence_url.starts_with("http") && !c.author.is_empty() && !c.licence.is_empty(), "{}", c.title);
        }
        let cat = &CREDITS[0];
        assert!(cat.required && cat.author.contains("Empire") && cat.licence == "CC BY 4.0" && cat.url.contains("0db8c53b5b3d474b8a7c90e2350994f6"));
    }

    /// The Credits page and each CC BY starter's tooltip are made from the same entry, so they can't drift.
    #[test]
    fn a_starter_that_needs_a_credit_says_it_in_its_tooltip() {
        for f in crate::starters::Figure::ALL {
            if let Some(c) = f.credit() {
                assert!(c.required, "{}", f.name());
                assert!(f.hint().contains(&c.line()), "{}'s tooltip leaves out its credit", f.name());
            }
        }
        assert!(crate::starters::Figure::Cat.credit().is_some());
        // Every shipped work that asks for a credit belongs to a starter that says so.
        for c in CREDITS.iter().filter(|c| c.required) {
            assert!(crate::starters::Figure::ALL.into_iter().any(|f| f.credit().is_some_and(|x| x.title == c.title)));
        }
    }
}
