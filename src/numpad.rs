//! The number pad's own keys, told apart from the number row.
//!
//! egui reports the pad's 1 and the row's 1 as the same key, and the number row picks brushes, so the
//! pad can't be read from egui's events. On Linux under X11 it is read from the keyboard's state
//! instead (which keys are down, from the X server, once a frame while the window has focus); the
//! pad's keys then send the view to a side, Blender style: 1 front, 3 right, 7 top, and with Ctrl
//! the side opposite. Elsewhere (Wayland, Windows, macOS) it reads nothing yet, so the pad's keys
//! still pick brushes, as they always have.

use crate::camera::Snap;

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

/// Watches the pad. One per app; `pressed` once a frame.
#[derive(Default)]
pub struct Numpad {
    #[cfg(target_os = "linux")]
    x: linux::Keys,
}

impl Numpad {
    /// The pad's digits that went down since the last call.
    pub fn pressed(&mut self) -> Vec<u8> {
        #[cfg(target_os = "linux")]
        return self.x.pressed();
        #[cfg(not(target_os = "linux"))]
        Vec::new()
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt as _;
    use x11rb::rust_connection::RustConnection;

    /// The keysym X gives the pad's digit `d` with Num Lock on (`XK_KP_0` is 0xFFB0).
    const KP_0: u32 = 0xFFB0;
    /// The pad's 0 to 9 with Num Lock off: Insert, End, Down, Next, Left, Begin, Right, Home, Up, Prior.
    const KP_NAVIGATION: [u32; 10] = [0xFF9E, 0xFF9C, 0xFF99, 0xFF9B, 0xFF96, 0xFF9D, 0xFF98, 0xFF95, 0xFF97, 0xFF9A];

    #[derive(Default)]
    pub struct Keys {
        link: Option<Link>,
        /// Tried and failed (no display, no extension): not tried again.
        gone: bool,
        down: [bool; 10],
    }

    struct Link {
        conn: RustConnection,
        /// The X keycode of each pad digit.
        codes: [Option<u8>; 10],
    }

    impl Link {
        fn open() -> Option<Link> {
            std::env::var_os("DISPLAY")?;
            let (conn, _) = x11rb::connect(None).ok()?;
            let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
            let map = conn.get_keyboard_mapping(min, max - min + 1).ok()?.reply().ok()?;
            let per = map.keysyms_per_keycode as usize;
            let mut codes = [None; 10];
            for (i, syms) in map.keysyms.chunks(per.max(1)).enumerate() {
                for d in 0..10usize {
                    if syms.iter().any(|s| *s == KP_0 + d as u32 || *s == KP_NAVIGATION[d]) {
                        codes[d] = Some(min + i as u8);
                    }
                }
            }
            Some(Link { conn, codes })
        }

        fn held(&self) -> Option<[bool; 10]> {
            let keys = self.conn.query_keymap().ok()?.reply().ok()?.keys;
            let mut out = [false; 10];
            for (d, code) in self.codes.iter().enumerate() {
                if let Some(c) = code {
                    out[d] = keys[(*c / 8) as usize] & (1 << (*c % 8)) != 0;
                }
            }
            Some(out)
        }
    }

    impl Keys {
        pub fn pressed(&mut self) -> Vec<u8> {
            if self.gone {
                return Vec::new();
            }
            if self.link.is_none() {
                self.link = Link::open();
                self.gone = self.link.is_none();
            }
            let Some(now) = self.link.as_ref().and_then(|l| l.held()) else { return Vec::new() };
            let new = (0..10u8).filter(|d| now[*d as usize] && !self.down[*d as usize]).collect();
            self.down = now;
            new
        }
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
}
