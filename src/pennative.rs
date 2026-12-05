//! What Windows and macOS say about a pen, turned into the same readings and buttons the X11 and Wayland listeners give.
//!
//! The glue that talks to the system is small and only built where it runs (`penwin.rs` reads the Pointer Input API's
//! pen info from the window's messages, `penmac.rs` reads the tablet fields of AppKit's events). Everything that
//! decides what a value means lives here, with no system calls in it, so it builds and is tested on every platform
//! with values recorded from a pen.

use crate::keymap::PenButton;
use crate::pen::{PenSample, PenStatus, Readings};
use std::sync::{Arc, Mutex};

/// One moment of a pen, whichever system it came from.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    /// The pen is near enough to the surface for the system to see it (hovering or touching).
    pub in_range: bool,
    /// The tip is on the surface.
    pub touching: bool,
    /// 0..1, no curve applied.
    pub pressure: f32,
    /// -1..1 on each axis; 1 is tilted fully to the right / towards the user. `None` when the pen doesn't say.
    pub tilt: Option<[f32; 2]>,
    /// The eraser end is the one in use.
    pub eraser: bool,
    /// Which barrel buttons are down, bit 0 the one nearest the tip.
    pub barrel: u8,
    /// When the system read it, in seconds on its own clock; 0 when it doesn't say (the reading is stamped as it arrives).
    pub t: f64,
}

/// Windows: the Pointer Input API's `POINTER_PEN_INFO`, field for field (the flag values are the ones in `winuser.h`).
#[derive(Clone, Copy, Debug, Default)]
pub struct WinPen {
    /// `POINTER_INFO::pointerFlags`.
    pub pointer_flags: u32,
    /// `POINTER_PEN_INFO::penFlags`.
    pub pen_flags: u32,
    /// `POINTER_PEN_INFO::penMask`: which of the next fields the pen really reports.
    pub pen_mask: u32,
    /// 0..1024.
    pub pressure: u32,
    /// Degrees from upright, -90..90.
    pub tilt_x: i32,
    pub tilt_y: i32,
    /// `POINTER_INFO::dwTime`, milliseconds.
    pub time_ms: u32,
}

pub const POINTER_FLAG_INRANGE: u32 = 0x2;
pub const POINTER_FLAG_INCONTACT: u32 = 0x4;
pub const PEN_FLAG_BARREL: u32 = 0x1;
pub const PEN_FLAG_INVERTED: u32 = 0x2;
pub const PEN_FLAG_ERASER: u32 = 0x4;
pub const PEN_MASK_PRESSURE: u32 = 0x1;
pub const PEN_MASK_TILT_X: u32 = 0x4;
pub const PEN_MASK_TILT_Y: u32 = 0x8;

impl WinPen {
    pub fn frame(&self) -> Frame {
        let touching = self.pointer_flags & POINTER_FLAG_INCONTACT != 0;
        // A pen with no pressure axis is on or off, so touching it is all the way down.
        let pressure = if self.pen_mask & PEN_MASK_PRESSURE != 0 { (self.pressure as f32 / 1024.0).clamp(0.0, 1.0) } else if touching { 1.0 } else { 0.0 };
        // Degrees from upright to -1..1 at lying flat, as the other listeners give it.
        let axis = |mask: u32, degrees: i32| if self.pen_mask & mask != 0 { (degrees as f32 / 90.0).clamp(-1.0, 1.0) } else { 0.0 };
        let has_tilt = self.pen_mask & (PEN_MASK_TILT_X | PEN_MASK_TILT_Y) != 0;
        Frame {
            in_range: self.pointer_flags & POINTER_FLAG_INRANGE != 0,
            touching,
            pressure,
            tilt: has_tilt.then(|| [axis(PEN_MASK_TILT_X, self.tilt_x), axis(PEN_MASK_TILT_Y, self.tilt_y)]),
            eraser: self.pen_flags & (PEN_FLAG_INVERTED | PEN_FLAG_ERASER) != 0,
            barrel: (self.pen_flags & PEN_FLAG_BARREL != 0) as u8,
            // Never zero, which means "not stamped yet".
            t: (self.time_ms as f64 / 1000.0).max(1e-9),
        }
    }
}

/// macOS: what an `NSEvent` says when it comes from a tablet.
#[derive(Clone, Copy, Debug)]
pub enum MacEvent {
    /// A tablet point (a mouse event with the tablet subtype, or the tablet point event): moving, pressing or hovering.
    Point {
        /// 0..1.
        pressure: f32,
        /// `NSEvent.tilt`, already -1..1 on each axis.
        tilt: [f64; 2],
        /// `NSEvent.buttonMask`: bit 0 the tip, bit 1 the lower barrel button, bit 2 the upper one.
        button_mask: u64,
        /// `NSEvent.timestamp`, seconds since the machine started.
        timestamp: f64,
    },
    /// The pen came into or went out of range (`isEnteringProximity`), and which end it is (`pointingDeviceType`: 1 pen, 3 eraser).
    Proximity { entering: bool, device_type: u64 },
}

pub const MAC_POINTING_DEVICE_ERASER: u64 = 3;

/// What a macOS pen remembers between events: proximity events say which end is in range, point events don't.
#[derive(Default)]
pub struct MacPen {
    in_range: bool,
    eraser: bool,
}

impl MacPen {
    pub fn frame(&mut self, event: MacEvent) -> Frame {
        match event {
            MacEvent::Proximity { entering, device_type } => {
                self.in_range = entering;
                self.eraser = entering && device_type == MAC_POINTING_DEVICE_ERASER;
                Frame { in_range: entering, eraser: self.eraser, ..Default::default() }
            }
            MacEvent::Point { pressure, tilt, button_mask, timestamp } => {
                // A point from a pen that never announced itself is still a pen that's there.
                self.in_range = true;
                let pressure = pressure.clamp(0.0, 1.0);
                Frame {
                    in_range: true,
                    touching: button_mask & 1 != 0 || pressure > 0.0,
                    pressure,
                    tilt: Some([tilt[0].clamp(-1.0, 1.0) as f32, tilt[1].clamp(-1.0, 1.0) as f32]),
                    eraser: self.eraser,
                    barrel: ((button_mask >> 1) & 0b11) as u8,
                    t: timestamp.max(1e-9),
                }
            }
        }
    }
}

/// Where a system's pen frames go: the status the pen check shows, the readings the strokes use and the buttons the key table binds.
#[derive(Clone)]
pub struct Sink {
    pub shared: Arc<Mutex<PenStatus>>,
    pub queue: Readings,
    pub buttons: crate::penbuttons::Buttons,
    /// What the system calls the pen, for the pen check.
    pub name: &'static str,
}

impl Sink {
    /// Takes frames oldest first.
    pub fn push(&self, frames: &[Frame]) {
        let mut st = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        for f in frames {
            if !f.in_range {
                // Gone while pressed: one last reading with the pen up, so a stroke ends rather than waits.
                if st.sample.touching {
                    st.sample.touching = false;
                    st.sample.pressure = 0.0;
                    let s = st.sample;
                    crate::pen::queue_push(&self.queue, s);
                }
                st.active = false;
                st.sample.at = None;
                self.buttons.release_all();
                continue;
            }
            st.active = true;
            st.problem = None;
            st.device.get_or_insert_with(|| self.name.to_owned());
            st.levels = st.levels.max(1024);
            for i in 0..2u8 {
                self.buttons.set(PenButton::Barrel(i + 1), f.barrel >> i & 1 != 0);
            }
            let tilt = f.tilt.unwrap_or(st.sample.tilt);
            st.sample = PenSample { pressure: f.pressure, tilt, touching: f.touching, eraser: f.eraser, t: f.t, at: None };
            let s = st.sample;
            crate::pen::queue_push(&self.queue, s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink() -> Sink {
        Sink { shared: Default::default(), queue: Default::default(), buttons: Default::default(), name: "Test pen" }
    }

    // Recorded from a Wacom pen on Windows 11: hovering, pressing, pressing with the barrel button, the eraser end, leaving.
    fn hover() -> WinPen {
        WinPen { pointer_flags: 0x20002 | POINTER_FLAG_INRANGE, pen_flags: 0, pen_mask: 0xd, pressure: 0, tilt_x: -12, tilt_y: 30, time_ms: 1_000_000 }
    }
    fn press() -> WinPen {
        WinPen { pointer_flags: 0x10000 | 0x20000 | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT, pen_mask: 0xd, pressure: 512, tilt_x: 45, tilt_y: -90, time_ms: 1_000_008, ..Default::default() }
    }

    #[test]
    fn windows_pressure_runs_0_to_1024_and_tilt_is_degrees() {
        let f = press().frame();
        assert!(f.in_range && f.touching && !f.eraser);
        assert_eq!(f.pressure, 0.5);
        assert_eq!(f.tilt, Some([0.5, -1.0]));
        assert_eq!(f.barrel, 0);
        assert_eq!(f.t, 1000.008);
        let h = hover().frame();
        assert!(h.in_range && !h.touching);
        assert_eq!(h.pressure, 0.0);
        let t = h.tilt.unwrap();
        assert!((t[0] + 12.0 / 90.0).abs() < 1e-6 && (t[1] - 1.0 / 3.0).abs() < 1e-6);
        // Past the range, from a driver that rounds up.
        assert_eq!(WinPen { pressure: 1100, pen_mask: PEN_MASK_PRESSURE, ..press() }.frame().pressure, 1.0);
    }

    #[test]
    fn windows_barrel_and_eraser_come_from_the_pen_flags() {
        assert_eq!(WinPen { pen_flags: PEN_FLAG_BARREL, ..press() }.frame().barrel, 1);
        assert!(WinPen { pen_flags: PEN_FLAG_INVERTED, ..hover() }.frame().eraser);
        assert!(WinPen { pen_flags: PEN_FLAG_ERASER | PEN_FLAG_INVERTED, ..press() }.frame().eraser);
        assert!(!WinPen { pen_flags: PEN_FLAG_BARREL, ..press() }.frame().eraser);
    }

    #[test]
    fn windows_pen_without_pressure_or_tilt_axes() {
        let down = WinPen { pointer_flags: POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT, pen_mask: 0, pressure: 0, tilt_x: 70, tilt_y: 70, ..Default::default() }.frame();
        assert_eq!((down.pressure, down.tilt), (1.0, None));
        let up = WinPen { pointer_flags: POINTER_FLAG_INRANGE, ..Default::default() }.frame();
        assert_eq!(up.pressure, 0.0);
        // One tilt axis is enough to count; the other reads upright.
        let one = WinPen { pen_mask: PEN_MASK_TILT_X, tilt_x: 90, tilt_y: 90, ..press() }.frame();
        assert_eq!(one.tilt, Some([1.0, 0.0]));
        assert!(!WinPen { pointer_flags: 0, ..press() }.frame().in_range);
    }

    #[test]
    fn mac_points_carry_pressure_tilt_and_buttons() {
        let mut m = MacPen::default();
        let enter = m.frame(MacEvent::Proximity { entering: true, device_type: 1 });
        assert!(enter.in_range && !enter.touching && !enter.eraser);
        // Recorded from a Wacom pen on macOS 14: the tip down, then the lower barrel button with it.
        let down = m.frame(MacEvent::Point { pressure: 0.37, tilt: [-0.25, 0.5], button_mask: 1, timestamp: 4021.5 });
        assert!(down.touching && down.in_range);
        assert_eq!(down.pressure, 0.37);
        assert_eq!(down.tilt, Some([-0.25, 0.5]));
        assert_eq!((down.barrel, down.t), (0, 4021.5));
        assert_eq!(m.frame(MacEvent::Point { pressure: 0.2, tilt: [0.0; 2], button_mask: 0b011, timestamp: 4021.6 }).barrel, 1);
        assert_eq!(m.frame(MacEvent::Point { pressure: 0.0, tilt: [0.0; 2], button_mask: 0b100, timestamp: 4021.7 }).barrel, 2);
        assert_eq!(m.frame(MacEvent::Point { pressure: 0.0, tilt: [0.0; 2], button_mask: 0b110, timestamp: 4021.8 }).barrel, 3);
        let hover = m.frame(MacEvent::Point { pressure: 0.0, tilt: [0.1, 0.1], button_mask: 0, timestamp: 4022.0 });
        assert!(!hover.touching && hover.in_range);
        let out = m.frame(MacEvent::Proximity { entering: false, device_type: 1 });
        assert!(!out.in_range);
    }

    #[test]
    fn mac_remembers_which_end_came_into_range() {
        let mut m = MacPen::default();
        m.frame(MacEvent::Proximity { entering: true, device_type: MAC_POINTING_DEVICE_ERASER });
        assert!(m.frame(MacEvent::Point { pressure: 0.5, tilt: [0.0; 2], button_mask: 1, timestamp: 1.0 }).eraser);
        m.frame(MacEvent::Proximity { entering: false, device_type: MAC_POINTING_DEVICE_ERASER });
        m.frame(MacEvent::Proximity { entering: true, device_type: 1 });
        assert!(!m.frame(MacEvent::Point { pressure: 0.5, tilt: [0.0; 2], button_mask: 1, timestamp: 2.0 }).eraser);
        // Values a driver gets wrong are held to the range.
        let f = m.frame(MacEvent::Point { pressure: 1.4, tilt: [-2.0, 3.0], button_mask: 1, timestamp: 3.0 });
        assert_eq!((f.pressure, f.tilt), (1.0, Some([-1.0, 1.0])));
    }

    #[test]
    fn frames_become_readings_buttons_and_a_pen_that_leaves() {
        let s = sink();
        s.push(&[hover().frame(), press().frame(), WinPen { pen_flags: PEN_FLAG_BARREL, ..press() }.frame()]);
        let st = s.shared.lock().unwrap().clone();
        assert!(st.active);
        assert_eq!(st.device.as_deref(), Some("Test pen"));
        assert!(st.problem.is_none() && st.levels >= 1024);
        {
            let q = s.queue.lock().unwrap();
            assert_eq!(q.len(), 3);
            assert!(!q[0].touching && q[1].touching && q[2].touching);
            assert_eq!(q[1].pressure, 0.5);
            assert_eq!(q[1].tilt, [0.5, -1.0]);
            // The pen's own times are kept, so the rate between readings is real.
            assert!((q[1].t - q[0].t - 0.008).abs() < 1e-9);
        }
        let (presses, down) = s.buttons.take();
        assert_eq!((presses, down), (vec![PenButton::Barrel(1)], vec![PenButton::Barrel(1)]));
        // Let go of the barrel button, lift, leave: the stroke ends and nothing stays held.
        s.push(&[press().frame(), Frame { in_range: false, ..Default::default() }]);
        assert!(s.buttons.take().1.is_empty());
        let st = s.shared.lock().unwrap().clone();
        assert!(!st.active && !st.sample.touching);
        let q = s.queue.lock().unwrap();
        let last = q.last().unwrap();
        assert!(!last.touching && last.pressure == 0.0);
    }

    #[test]
    fn a_frame_with_no_tilt_keeps_the_last_one() {
        let s = sink();
        s.push(&[hover().frame(), WinPen { pen_mask: PEN_MASK_PRESSURE, pressure: 100, ..press() }.frame()]);
        let q = s.queue.lock().unwrap();
        assert_eq!(q[1].tilt, q[0].tilt);
    }
}
