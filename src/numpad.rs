//! The number pad's own keys, told apart from the number row.
//!
//! egui reports the pad's 1 and the row's 1 as the same key, and the number row picks brushes, so the
//! pad can't be read from egui's events. winit does tell them apart (the pad's keys are `Numpad1` and
//! so on, whatever Num Lock says), so Barro runs eframe on its own event loop and `Watch` looks at
//! each key press on its way to egui. The pad's keys then send the view to a side, Blender style: 1
//! front, 3 right, 7 top, and with Ctrl the side opposite. That is the same on Linux (X11 and
//! Wayland), Windows and macOS.

use crate::camera::Snap;
use eframe::UserEvent;
use std::sync::{Arc, Mutex};
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, ElementState, StartCause, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::WindowId;

/// The side the pad's key `digit` looks from, or the opposite one with Ctrl.
pub fn side(digit: u8, ctrl: bool) -> Option<Snap> {
    let front = match digit {
        1 => Snap::Front,
        3 => Snap::Right,
        7 => Snap::Top,
        _ => return None,
    };
    Some(if ctrl { crate::camviews::opposite(front) } else { front })
}

/// The egui key a pad digit arrives as, so the brush shortcut it would also trigger can be taken away.
pub fn egui_key(digit: u8) -> Option<egui::Key> {
    use egui::Key::*;
    [Num0, Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9].get(digit as usize).copied()
}

/// The digit a pad key is, from the key's place on the keyboard (not what it types, which changes with Num Lock).
fn digit(code: KeyCode) -> Option<u8> {
    use KeyCode::*;
    [Numpad0, Numpad1, Numpad2, Numpad3, Numpad4, Numpad5, Numpad6, Numpad7, Numpad8, Numpad9].iter().position(|c| *c == code).map(|d| d as u8)
}

/// What the event loop has seen of the pad and the Ctrl keys.
#[derive(Default)]
struct Seen {
    /// The pad's digits that went down and haven't been read yet, each with whether Ctrl was down at the time.
    presses: Vec<(u8, bool)>,
    /// Left and right Ctrl.
    ctrl: [bool; 2],
}

type Queue = Arc<Mutex<Seen>>;

/// The app's end of the pad. One per app; `pressed` once a frame.
#[derive(Default)]
pub struct Numpad {
    queue: Queue,
}

impl Numpad {
    /// The pad's digits that went down since the last call, each with whether Ctrl was held as it did.
    pub fn pressed(&mut self) -> Vec<(u8, bool)> {
        std::mem::take(&mut self.queue.lock().unwrap_or_else(|e| e.into_inner()).presses)
    }

    /// The other end, for the event loop to fill.
    pub fn tap(&self) -> Tap {
        Tap(self.queue.clone())
    }
}

/// The event loop's end of the pad.
#[derive(Clone)]
pub struct Tap(Queue);

impl Tap {
    /// Notes the key if it is a fresh press of a pad key; a held key's repeats and the presses winit makes up when the window gains focus don't count.
    /// Ctrl is followed here too, from the same stream of key events, so a quick Ctrl+pad press can't arrive before the Ctrl does.
    fn see(&self, event: &WindowEvent) {
        let mut seen = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match event {
            // Ctrl held as the window loses focus would otherwise stay held.
            WindowEvent::Focused(false) => seen.ctrl = [false; 2],
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
                let PhysicalKey::Code(code) = event.physical_key else { return };
                let down = event.state == ElementState::Pressed;
                match code {
                    KeyCode::ControlLeft => seen.ctrl[0] = down,
                    KeyCode::ControlRight => seen.ctrl[1] = down,
                    _ => {
                        if let (true, false, Some(d)) = (down, event.repeat, digit(code)) {
                            let ctrl = seen.ctrl[0] || seen.ctrl[1];
                            seen.presses.push((d, ctrl));
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Runs eframe's own event handler and lets the pad's key presses be seen on their way to it.
pub struct Watch<'a> {
    pub app: eframe::EframeWinitApplication<'a>,
    pub tap: Tap,
}

impl ApplicationHandler<UserEvent> for Watch<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.app.resumed(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId, event: WindowEvent) {
        self.tap.see(&event);
        self.app.window_event(event_loop, window_id, event);
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        self.app.new_events(event_loop, cause);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        self.app.user_event(event_loop, event);
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, device_id: DeviceId, event: DeviceEvent) {
        self.app.device_event(event_loop, device_id, event);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.app.about_to_wait(event_loop);
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.app.suspended(event_loop);
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.app.exiting(event_loop);
    }

    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.app.memory_warning(event_loop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pads_one_three_and_seven_look_from_front_right_and_top_and_ctrl_takes_the_opposite() {
        assert_eq!(side(1, false), Some(Snap::Front));
        assert_eq!(side(1, true), Some(Snap::Back));
        assert_eq!(side(3, false), Some(Snap::Right));
        assert_eq!(side(3, true), Some(Snap::Left));
        assert_eq!(side(7, false), Some(Snap::Top));
        assert_eq!(side(7, true), Some(Snap::Bottom));
        for other in [0, 2, 4, 5, 6, 8, 9] {
            assert_eq!(side(other, false), None);
        }
    }

    #[test]
    fn each_digit_has_the_egui_key_the_number_row_would_send() {
        assert_eq!(egui_key(1), Some(egui::Key::Num1));
        assert_eq!(egui_key(9), Some(egui::Key::Num9));
        assert_eq!(egui_key(10), None);
    }

    #[test]
    fn the_pad_is_told_from_the_number_row_by_where_the_key_is() {
        assert_eq!(digit(KeyCode::Numpad1), Some(1));
        assert_eq!(digit(KeyCode::Numpad7), Some(7));
        assert_eq!(digit(KeyCode::Numpad0), Some(0));
        assert_eq!(digit(KeyCode::Digit1), None);
        assert_eq!(digit(KeyCode::NumpadEnter), None);
    }

    #[test]
    fn a_pad_press_is_read_once_and_in_order() {
        let mut pad = Numpad::default();
        pad.tap().0.lock().unwrap().presses.extend([(3, false), (1, true)]);
        assert_eq!(pad.pressed(), vec![(3, false), (1, true)]);
        assert!(pad.pressed().is_empty());
    }
}
