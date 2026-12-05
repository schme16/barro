//! The buttons on the pen's barrel and the tablet's own keys, as the pen thread and the Wayland reader find them.
//!
//! A press is kept until a frame reads it, so a quick tap between two frames isn't lost, and what is held now is
//! kept beside it for the actions you hold. What they do is in the key table (`keymap.rs`): a barrel button
//! can be given any action, the way a key can.
//!
//! The driver also sends a barrel button as a middle or right click, which the view would turn or slide with; a button
//! you've bound is left out of what the view sees (`pointer_button`, used in `raw_input_hook`).

use crate::keymap::PenButton;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct State {
    presses: Vec<PenButton>,
    down: Vec<PenButton>,
}

/// Shared between the pen thread, the Wayland reader and the app.
#[derive(Clone, Default)]
pub struct Buttons(Arc<Mutex<State>>);

impl Buttons {
    /// A button went down or came up.
    pub fn set(&self, button: PenButton, pressed: bool) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if pressed {
            if !s.down.contains(&button) {
                s.down.push(button);
                s.presses.push(button);
            }
        } else {
            s.down.retain(|b| *b != button);
        }
    }

    /// The buttons that went down since the last call, and the ones down now. Call once a frame.
    pub fn take(&self) -> (Vec<PenButton>, Vec<PenButton>) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        (std::mem::take(&mut s.presses), s.down.clone())
    }

    /// Lets go of everything (the pen left, or its device went).
    pub fn release_all(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).down.clear();
    }
}

/// The barrel button an X11 pen button number is: 2 and 3 are the two on a Wacom-style barrel, 8 and 9 the next two (4 to 7 are the wheel, and 1 is the tip).
pub fn barrel_from_x11(detail: u32) -> Option<PenButton> {
    Some(PenButton::Barrel(match detail {
        2 => 1,
        3 => 2,
        8 => 3,
        9 => 4,
        _ => return None,
    }))
}

/// The tablet key an X11 pad button number is: 1 to 3, then 8 and up with the wheel's 4 to 7 left out so the keys count on without gaps.
pub fn express_from_x11(detail: u32) -> Option<PenButton> {
    match detail {
        1..=3 => Some(PenButton::Express(detail as u8)),
        8..=35 => Some(PenButton::Express((detail - 4) as u8)),
        _ => None,
    }
}

/// The barrel button a Linux input button code is (BTN_STYLUS, BTN_STYLUS2 and BTN_STYLUS3, which are what the tablet protocol on Wayland reports).
pub fn barrel_from_evdev(code: u32) -> Option<PenButton> {
    Some(PenButton::Barrel(match code {
        0x14b => 1,
        0x14c => 2,
        0x149 => 3,
        _ => return None,
    }))
}

/// A tablet key from the Wayland protocol's zero-based count.
pub fn express_from_index(index: u32) -> Option<PenButton> {
    (index < 32).then(|| PenButton::Express(index as u8 + 1))
}

/// The pointer button a driver sends with a barrel button too, if it does.
pub fn pointer_button(button: PenButton) -> Option<egui::PointerButton> {
    match button {
        PenButton::Barrel(1) => Some(egui::PointerButton::Middle),
        PenButton::Barrel(2) => Some(egui::PointerButton::Secondary),
        PenButton::Barrel(3) => Some(egui::PointerButton::Extra1),
        PenButton::Barrel(4) => Some(egui::PointerButton::Extra2),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tap_between_two_frames_is_still_read_once_and_a_held_button_is_held() {
        let b = Buttons::default();
        b.set(PenButton::Barrel(1), true);
        b.set(PenButton::Barrel(1), false);
        let (presses, down) = b.take();
        assert_eq!(presses, vec![PenButton::Barrel(1)]);
        assert!(down.is_empty());
        b.set(PenButton::Barrel(2), true);
        b.set(PenButton::Barrel(2), true);
        let (presses, down) = b.take();
        assert_eq!((presses, down), (vec![PenButton::Barrel(2)], vec![PenButton::Barrel(2)]));
        // Still held a frame later, but not pressed again.
        let (presses, down) = b.take();
        assert!(presses.is_empty());
        assert_eq!(down, vec![PenButton::Barrel(2)]);
        b.release_all();
        assert!(b.take().1.is_empty());
    }

    #[test]
    fn the_numbers_the_systems_use_become_barrel_buttons_and_tablet_keys() {
        assert_eq!(barrel_from_x11(2), Some(PenButton::Barrel(1)));
        assert_eq!(barrel_from_x11(3), Some(PenButton::Barrel(2)));
        assert_eq!(barrel_from_x11(1), None);
        assert_eq!(barrel_from_x11(4), None);
        assert_eq!(barrel_from_evdev(0x14b), Some(PenButton::Barrel(1)));
        assert_eq!(barrel_from_evdev(0x14c), Some(PenButton::Barrel(2)));
        assert_eq!(express_from_x11(3), Some(PenButton::Express(3)));
        assert_eq!(express_from_x11(5), None);
        assert_eq!(express_from_x11(8), Some(PenButton::Express(4)));
        assert_eq!(express_from_index(0), Some(PenButton::Express(1)));
        assert_eq!(express_from_index(40), None);
    }

    #[test]
    fn a_barrel_button_is_the_pointer_button_the_driver_makes_of_it() {
        assert_eq!(pointer_button(PenButton::Barrel(1)), Some(egui::PointerButton::Middle));
        assert_eq!(pointer_button(PenButton::Barrel(2)), Some(egui::PointerButton::Secondary));
        assert_eq!(pointer_button(PenButton::Express(1)), None);
    }
}
