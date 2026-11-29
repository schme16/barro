//! The number pad's own keys, told apart from the number row.
//!
//! egui reports the pad's 1 and the row's 1 as the same key, and the number row picks brushes, so the
//! pad can't be read from egui's events. winit does tell them apart (the pad's keys are `Numpad1` and
//! so on, whatever Num Lock says), so Barro runs eframe on its own event loop and `Watch` looks at
//! each key press on its way to egui. What the pad's keys then do is in the key table (`keymap.rs`):
//! 1 front, 3 right, 7 top, and with Ctrl the side opposite, Blender style, unless you've bound them to
//! something else. That is the same on Linux (X11 and Wayland), Windows and macOS.

use crate::keymap::Mods;
use eframe::UserEvent;
use std::sync::{Arc, Mutex};
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, ElementState, StartCause, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::WindowId;

/// Which pad key it is, from the key's place on the keyboard (not what it types, which changes with Num Lock): the digits are 0 to 9, then `.` `+` `-` `*` `/` and Enter (see `keymap::Code::Pad`).
fn pad_key(code: KeyCode) -> Option<u8> {
    use KeyCode::*;
    [Numpad0, Numpad1, Numpad2, Numpad3, Numpad4, Numpad5, Numpad6, Numpad7, Numpad8, Numpad9, NumpadDecimal, NumpadAdd, NumpadSubtract, NumpadMultiply, NumpadDivide, NumpadEnter].iter().position(|c| *c == code).map(|d| d as u8)
}

/// What the event loop has seen of the pad and the modifier keys.
#[derive(Default)]
struct Seen {
    /// The pad's keys that went down and haven't been read yet, each with the modifiers down at the time.
    presses: Vec<(u8, Mods)>,
    /// Left and right Ctrl, Shift and Alt.
    ctrl: [bool; 2],
    shift: [bool; 2],
    alt: [bool; 2],
}

type Queue = Arc<Mutex<Seen>>;

/// The app's end of the pad. One per app; `pressed` once a frame.
#[derive(Default)]
pub struct Numpad {
    queue: Queue,
}

impl Numpad {
    /// The pad's keys that went down since the last call, each with the modifiers held as it did.
    pub fn pressed(&mut self) -> Vec<(u8, Mods)> {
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
    /// The modifiers are followed here too, from the same stream of key events, so a quick Ctrl+pad press can't arrive before the Ctrl does.
    fn see(&self, event: &WindowEvent) {
        let mut seen = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match event {
            // Ctrl held as the window loses focus would otherwise stay held.
            WindowEvent::Focused(false) => {
                seen.ctrl = [false; 2];
                seen.shift = [false; 2];
                seen.alt = [false; 2];
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
                let PhysicalKey::Code(code) = event.physical_key else { return };
                let down = event.state == ElementState::Pressed;
                match code {
                    KeyCode::ControlLeft => seen.ctrl[0] = down,
                    KeyCode::ControlRight => seen.ctrl[1] = down,
                    KeyCode::ShiftLeft => seen.shift[0] = down,
                    KeyCode::ShiftRight => seen.shift[1] = down,
                    KeyCode::AltLeft => seen.alt[0] = down,
                    KeyCode::AltRight => seen.alt[1] = down,
                    _ => {
                        if let (true, false, Some(d)) = (down, event.repeat, pad_key(code)) {
                            let mods = Mods { ctrl: seen.ctrl[0] || seen.ctrl[1], shift: seen.shift[0] || seen.shift[1], alt: seen.alt[0] || seen.alt[1] };
                            seen.presses.push((d, mods));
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
    fn the_pad_is_told_from_the_number_row_by_where_the_key_is() {
        assert_eq!(pad_key(KeyCode::Numpad1), Some(1));
        assert_eq!(pad_key(KeyCode::Numpad7), Some(7));
        assert_eq!(pad_key(KeyCode::Numpad0), Some(0));
        assert_eq!(pad_key(KeyCode::NumpadDecimal), Some(10));
        assert_eq!(pad_key(KeyCode::NumpadEnter), Some(15));
        assert_eq!(pad_key(KeyCode::Digit1), None);
    }

    #[test]
    fn a_pad_press_is_read_once_and_in_order() {
        let mut pad = Numpad::default();
        pad.tap().0.lock().unwrap().presses.extend([(3, Mods::NONE), (1, Mods::CTRL)]);
        assert_eq!(pad.pressed(), vec![(3, Mods::NONE), (1, Mods::CTRL)]);
        assert!(pad.pressed().is_empty());
    }
}
