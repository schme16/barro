//! Moving about the model: which drag turns the view, which slides it and which zooms, for people who
//! come from other sculpting and 3D programs.
//!
//! There are four presets. **Barro** is how it has always been: right-drag turns, middle-drag slides, the
//! wheel zooms, and a drag that begins off the model turns (Shift slides, Ctrl zooms). **Blender** keeps the
//! view on the middle button. **ZBrush** keeps it on empty space and Alt. **Nomad** keeps it on the fingers.
//! Everything here is a plain question with a plain answer, so it is tested without a window; `app.rs` asks
//! it as a drag begins and as it goes on.
//!
//! The wheel zooms, and two fingers slide and pinch, in all four. The number pad's views and the keys that
//! hold a turn, a slide or a zoom (so a pen button can move the view) are in the key table (`keymap.rs`).

use crate::keymap::Mods;

/// How a drag that isn't sculpting moves the view.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Nav {
    Orbit,
    Pan,
    Zoom,
}

/// The pointer buttons that matter here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button {
    Primary,
    Secondary,
    Middle,
}

/// What is moving the pointer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Device {
    Mouse,
    Pen,
    Touch,
}

/// The fingers on the screen, counted from the touch events egui is sent.
#[derive(Default)]
pub struct Touch {
    down: std::collections::HashSet<u64>,
}

impl Touch {
    /// Reads this frame's touches. Call once a frame.
    pub fn update(&mut self, ctx: &egui::Context) {
        ctx.input(|i| {
            for e in &i.events {
                if let egui::Event::Touch { id, phase, .. } = e {
                    match phase {
                        egui::TouchPhase::Start | egui::TouchPhase::Move => {
                            self.down.insert(id.0);
                        }
                        egui::TouchPhase::End | egui::TouchPhase::Cancel => {
                            self.down.remove(&id.0);
                        }
                    }
                }
            }
        });
    }

    /// Whether a finger (or a pen that sends touches) is down.
    pub fn any(&self) -> bool {
        !self.down.is_empty()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Preset {
    Barro,
    Blender,
    ZBrush,
    Nomad,
}

impl Preset {
    pub const ALL: [Preset; 4] = [Preset::Barro, Preset::Blender, Preset::ZBrush, Preset::Nomad];

    pub fn id(self) -> &'static str {
        match self {
            Preset::Barro => "barro",
            Preset::Blender => "blender",
            Preset::ZBrush => "zbrush",
            Preset::Nomad => "nomad",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Preset::Barro => "Barro",
            Preset::Blender => "Blender",
            Preset::ZBrush => "ZBrush",
            Preset::Nomad => "Nomad",
        }
    }

    pub fn parse(text: &str) -> Option<Preset> {
        Preset::ALL.into_iter().find(|p| p.id().eq_ignore_ascii_case(text.trim()))
    }

    /// One line on who it suits.
    pub fn about(self) -> &'static str {
        match self {
            Preset::Barro => "Right-drag turns, middle-drag slides. A drag that starts off the model turns, so a pen alone can do both.",
            Preset::Blender => "The middle button moves the view: drag to turn, Shift to slide, Ctrl to zoom. The number pad swings to the sides.",
            Preset::ZBrush => "Drag on empty space to turn. Hold Alt to slide, and let go of Alt part way to zoom. Shift snaps the turn square.",
            Preset::Nomad => "One finger turns the view; two fingers slide and pinch. With a pen or a mouse, drag on empty space to turn.",
        }
    }

    /// How each move is made, for the table beside the choice.
    pub fn how(self) -> [(&'static str, &'static str); 4] {
        match self {
            Preset::Barro => [("Turn", "Right-drag, or drag off the model"), ("Slide", "Middle-drag, or Shift and drag off the model"), ("Zoom", "The wheel, or Ctrl and drag off the model"), ("Touch", "Two fingers slide and pinch")],
            Preset::Blender => [("Turn", "Middle-drag"), ("Slide", "Shift and middle-drag"), ("Zoom", "The wheel, or Ctrl and middle-drag"), ("Touch", "Two fingers slide and pinch")],
            Preset::ZBrush => [("Turn", "Drag on empty space"), ("Slide", "Alt and drag on empty space"), ("Zoom", "The wheel, or Alt and drag, then let go of Alt"), ("Snap", "Shift while turning settles square")],
            Preset::Nomad => [("Turn", "One finger, or drag on empty space"), ("Slide", "Two fingers (or middle-drag)"), ("Zoom", "Pinch (or the wheel)"), ("Sculpt", "The pen, or a mouse on the model")],
        }
    }

    /// What a drag with the secondary or middle button does, wherever it begins; none when the button isn't the view's.
    pub fn by_button(self, button: Button, mods: Mods) -> Option<Nav> {
        match (self, button) {
            (_, Button::Primary) => None,
            (Preset::Blender, Button::Middle) => Some(if mods.shift { Nav::Pan } else if mods.ctrl { Nav::Zoom } else { Nav::Orbit }),
            (Preset::Blender, Button::Secondary) => None,
            (_, Button::Secondary) => Some(Nav::Orbit),
            (_, Button::Middle) => Some(Nav::Pan),
        }
    }

    /// What a primary drag does when it begins somewhere the brush can't take it (off the model, or on another object).
    pub fn off_model(self, device: Device, mods: Mods) -> Option<Nav> {
        match self {
            // The mouse has its middle button, so a plain left drag on empty space is left for what comes next (selecting, in Blender); a pen or a finger has no other way to move.
            Preset::Blender if device == Device::Mouse => None,
            Preset::ZBrush if mods.alt => Some(Nav::Pan),
            Preset::ZBrush | Preset::Nomad => Some(Nav::Orbit),
            _ => Some(if mods.shift { Nav::Pan } else if mods.ctrl { Nav::Zoom } else { Nav::Orbit }),
        }
    }

    /// Whether a primary press is the view's even on the model: a finger in Nomad turns the view and never sculpts.
    pub fn takes_press(self, device: Device) -> bool {
        self == Preset::Nomad && device == Device::Touch
    }

    /// ZBrush: Alt and drag slides, and letting go of Alt in the middle of it zooms from there. `began_with_alt` is whether the drag began that way.
    pub fn carry_on(self, nav: Nav, began_with_alt: bool, mods: Mods) -> Nav {
        if self == Preset::ZBrush && nav == Nav::Pan && began_with_alt && !mods.alt { Nav::Zoom } else { nav }
    }

    /// Whether the turn settles square to the nearest side while these are held (the `Snap` key does it in all of them).
    pub fn snaps(self, mods: Mods) -> bool {
        self == Preset::ZBrush && mods.shift
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn barro_is_how_it_has_always_been() {
        let p = Preset::Barro;
        assert_eq!(p.by_button(Button::Secondary, Mods::NONE), Some(Nav::Orbit));
        assert_eq!(p.by_button(Button::Middle, Mods::NONE), Some(Nav::Pan));
        for device in [Device::Mouse, Device::Pen, Device::Touch] {
            assert_eq!(p.off_model(device, Mods::NONE), Some(Nav::Orbit));
            assert_eq!(p.off_model(device, Mods::SHIFT), Some(Nav::Pan));
            assert_eq!(p.off_model(device, Mods::CTRL), Some(Nav::Zoom));
            assert!(!p.takes_press(device));
        }
    }

    #[test]
    fn blender_turns_on_the_middle_button_and_leaves_the_right_one_alone() {
        let p = Preset::Blender;
        assert_eq!(p.by_button(Button::Middle, Mods::NONE), Some(Nav::Orbit));
        assert_eq!(p.by_button(Button::Middle, Mods::SHIFT), Some(Nav::Pan));
        assert_eq!(p.by_button(Button::Middle, Mods::CTRL), Some(Nav::Zoom));
        assert_eq!(p.by_button(Button::Secondary, Mods::NONE), None);
        // A mouse's left drag on empty space does nothing; a pen, which has no middle button, still turns.
        assert_eq!(p.off_model(Device::Mouse, Mods::NONE), None);
        assert_eq!(p.off_model(Device::Pen, Mods::NONE), Some(Nav::Orbit));
    }

    #[test]
    fn zbrush_turns_on_empty_space_slides_with_alt_and_zooms_when_alt_is_let_go() {
        let p = Preset::ZBrush;
        assert_eq!(p.off_model(Device::Mouse, Mods::NONE), Some(Nav::Orbit));
        assert_eq!(p.off_model(Device::Mouse, Mods::ALT), Some(Nav::Pan));
        assert_eq!(p.carry_on(Nav::Pan, true, Mods::ALT), Nav::Pan);
        assert_eq!(p.carry_on(Nav::Pan, true, Mods::NONE), Nav::Zoom);
        // A slide that began on the middle button isn't turned into a zoom by not holding Alt.
        assert_eq!(p.carry_on(Nav::Pan, false, Mods::NONE), Nav::Pan);
        assert_eq!(p.carry_on(Nav::Orbit, true, Mods::NONE), Nav::Orbit);
        assert!(p.snaps(Mods::SHIFT));
        assert!(!p.snaps(Mods::NONE));
        assert!(!Preset::Barro.snaps(Mods::SHIFT));
    }

    #[test]
    fn nomad_gives_a_finger_the_view_and_the_pen_the_clay() {
        let p = Preset::Nomad;
        assert!(p.takes_press(Device::Touch));
        assert!(!p.takes_press(Device::Pen));
        assert!(!p.takes_press(Device::Mouse));
        assert_eq!(p.off_model(Device::Pen, Mods::NONE), Some(Nav::Orbit));
    }

    #[test]
    fn a_preset_reads_back_by_its_name_and_each_says_how_it_turns_slides_and_zooms() {
        for p in Preset::ALL {
            assert_eq!(Preset::parse(p.id()), Some(p));
            assert_eq!(Preset::parse(&p.name().to_uppercase()), Some(p));
            let how = p.how();
            assert!(["Turn", "Slide", "Zoom"].iter().all(|w| how.iter().any(|(k, _)| k == w)), "{} lacks one", p.name());
            assert!(!p.about().is_empty());
        }
        assert_eq!(Preset::parse("maya"), None);
    }
}
