//! Pen pressure and tilt on X11 through XInput2 raw events.
//!
//! winit gives no pen pressure on X11, so a background thread opens its own X connection,
//! finds every pointer device with an "Abs Pressure" valuator, and listens for raw events
//! on the root window. Raw events reach every client that asks for them, whatever window
//! the pointer is over and whoever holds a grab, so they never fight winit's own input.
//! Position still comes from egui; this only adds pressure, tilt and contact.

use std::sync::{Arc, Mutex};


/// One reading from the pen.
#[derive(Clone, Copy, Debug, Default)]
pub struct PenSample {
    /// 0..1, straight from the device (no curve applied).
    pub pressure: f32,
    /// -1..1 on each axis; 1 means tilted fully to the right / towards the user.
    pub tilt: [f32; 2],
    /// The tip is on the surface.
    pub touching: bool,
    /// The eraser end of the pen is the one in use.
    pub eraser: bool,
    /// When it was read, in seconds on the pen's own clock (set as it joins the queue). Only
    /// differences mean anything: it gives the rate, and which readings belong to which moment.
    pub t: f64,
    /// Where the pen says it is, in window points, when the window system sends that with the
    /// pressure (Wayland's tablet protocol does; X11's raw events don't).
    pub at: Option<[f32; 2]>,
}

/// Seconds since the first reading anywhere, for `PenSample::t`.
fn clock() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()
}

#[derive(Clone, Debug, Default)]
pub struct PenStatus {
    /// Name of the last pen that sent anything, or the first one found.
    pub device: Option<String>,
    /// Pressure levels the device reports.
    pub levels: u32,
    /// The pen, not a mouse, moved the pointer last.
    pub active: bool,
    pub sample: PenSample,
    /// Why there is no pen input, when there is none.
    pub problem: Option<String>,
}

/// What the pen reported since the frame before, oldest first (one per raw event, each with its
/// own pressure), so a stroke can follow all of them and not one reading a frame.
pub type Readings = Arc<Mutex<Vec<PenSample>>>;

/// The queue never holds more than this (a pen hovering for a long while, with no frame taking
/// them); the oldest go.
const QUEUE_MAX: usize = 4096;

pub(crate) fn queue_push(queue: &Mutex<Vec<PenSample>>, mut sample: PenSample) {
    if sample.t == 0.0 {
        sample.t = clock();
    }
    let mut q = queue.lock().unwrap();
    if q.len() >= QUEUE_MAX {
        q.drain(..QUEUE_MAX / 2);
    }
    q.push(sample);
}

/// Handle to the pen thread. Cheap to read every frame.
pub struct PenInput {
    shared: Arc<Mutex<PenStatus>>,
    queue: Readings,
    /// The buttons on the pen's barrel and the tablet's own keys.
    buttons: crate::penbuttons::Buttons,
    /// On Wayland, the tablet protocol, read each frame on the window's thread.
    #[cfg(target_os = "linux")]
    wayland: std::cell::RefCell<Option<octotablet::Manager>>,
    window_seen: std::cell::Cell<bool>,
}

impl PenInput {
    /// Starts listening. Never fails: if X11 or XInput2 is missing, `status().problem` says so.
    pub fn start(ctx: egui::Context) -> Self {
        let shared = Arc::new(Mutex::new(PenStatus::default()));
        let thread_shared = shared.clone();
        let queue = Readings::default();
        let buttons = crate::penbuttons::Buttons::default();
        #[cfg(target_os = "linux")]
        let thread_queue = queue.clone();
        #[cfg(target_os = "linux")]
        {
            let thread_buttons = buttons.clone();
            let spawned = std::thread::Builder::new().name("pen-xi2".into()).spawn(move || {
                if let Err(e) = xinput2::run(&thread_shared, &thread_queue, &thread_buttons, &ctx) {
                    log::warn!("pen input stopped: {e:#}");
                    thread_shared.lock().unwrap().problem = Some(format!("{e:#}"));
                }
            });
            if let Err(e) = spawned {
                shared.lock().unwrap().problem = Some(format!("could not start the pen thread: {e}"));
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (thread_shared, ctx);
        Self { shared, queue, buttons, #[cfg(target_os = "linux")] wayland: Default::default(), window_seen: Default::default() }
    }

    pub fn status(&self) -> PenStatus {
        self.shared.lock().unwrap().clone()
    }

    /// Everything the pen reported since the last call, oldest first. Call once a frame.
    pub fn take_readings(&self) -> Vec<PenSample> {
        std::mem::take(&mut *self.queue.lock().unwrap())
    }

    /// The pen's barrel buttons and the tablet's keys that went down since the last call, and the ones down now. Call once a frame.
    pub fn take_buttons(&self) -> (Vec<crate::keymap::PenButton>, Vec<crate::keymap::PenButton>) {
        self.buttons.take()
    }

    /// Presses or lets go of a button as if the pen had (`BARRO_PEN_DEMO` and the key editor's capture).
    pub fn push_button(&self, button: crate::keymap::PenButton, pressed: bool) {
        self.buttons.set(button, pressed);
    }

    /// Names a pen that isn't there, so a capture can show the pen check with a pen in it
    /// (`BARRO_PEN_DEMO`, with `push_reading` for what it sends).
    pub fn pretend(&self, name: &str, levels: u32) {
        let mut st = self.shared.lock().unwrap();
        st.device = Some(name.to_owned());
        st.levels = levels;
        st.problem = None;
    }

    /// Adds a reading as if the pen had sent it (the bench plays its fast strokes this way).
    pub fn push_reading(&self, sample: PenSample) {
        {
            let mut st = self.shared.lock().unwrap();
            st.active = true;
            st.sample = sample;
        }
        queue_push(&self.queue, sample);
    }

    /// Once the window exists: on Wayland, listen to the tablet protocol, since there's no X11
    /// to ask. Call every frame with the window; only the first call does anything.
    pub fn attach_window(&self, window: &(impl raw_window_handle::HasDisplayHandle + raw_window_handle::HasWindowHandle)) {
        if self.window_seen.replace(true) {
            return;
        }
        #[cfg(target_os = "linux")]
        if let Ok(display) = window.display_handle()
            && matches!(display.as_raw(), raw_window_handle::RawDisplayHandle::Wayland(_))
        {
            // Safety: the window lives as long as the app, and so as long as this listener.
            match unsafe { octotablet::Builder::new().build_raw(window) } {
                Ok(m) => {
                    *self.wayland.borrow_mut() = Some(m);
                    self.shared.lock().unwrap().problem = None;
                    log::info!("pen input: Wayland tablet protocol");
                }
                Err(e) => log::warn!("pen input on Wayland: {e}"),
            }
        }
        // Windows and macOS: listen to the window system's own pen events, now there's a window to listen on.
        #[cfg(any(windows, target_os = "macos"))]
        {
            let sink = crate::pennative::Sink { shared: self.shared.clone(), queue: self.queue.clone(), buttons: self.buttons.clone(), name: "Pen" };
            #[cfg(windows)]
            let ok = match window.window_handle().map(|h| h.as_raw()) {
                Ok(raw_window_handle::RawWindowHandle::Win32(h)) => crate::penwin::attach(h.hwnd.get(), sink),
                _ => false,
            };
            #[cfg(target_os = "macos")]
            let ok = {
                let _ = window;
                crate::penmac::attach(sink)
            };
            if ok {
                log::info!("pen input: the window system's pen events");
            } else {
                log::warn!("pen input: could not listen for the window system's pen events");
            }
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        let _ = window;
    }

    /// Read what the Wayland tablet protocol sent since last frame. Call once a frame.
    pub fn pump(&self) {
        #[cfg(target_os = "linux")]
        {
            let mut wl = self.wayland.borrow_mut();
            let Some(manager) = wl.as_mut() else { return };
            let Ok(events) = manager.pump() else { return };
            let mut st = self.shared.lock().unwrap();
            // The readings of the frame being read, which take the compositor's time for it when
            // its closing event arrives (all the poses in a frame happened together).
            let mut batch: Vec<PenSample> = Vec::new();
            for e in events {
                if let octotablet::events::Event::Pad { event: octotablet::events::PadEvent::Button { button_idx, pressed, .. }, .. } = &e
                    && let Some(b) = crate::penbuttons::express_from_index(*button_idx)
                {
                    self.buttons.set(b, *pressed);
                    continue;
                }
                let octotablet::events::Event::Tool { tool, event } = e else { continue };
                use octotablet::events::ToolEvent;
                // Every pose, down and up is a reading, so the stroke gets each one's pressure.
                let reading = matches!(event, ToolEvent::Pose(_) | ToolEvent::Down | ToolEvent::Up);
                match event {
                    ToolEvent::In { .. } => {
                        st.active = true;
                        st.device = Some(tool.name.clone().unwrap_or_else(|| "Pen".to_owned()));
                        st.levels = st.levels.max(65536);
                        st.sample.eraser = tool.tool_type == Some(octotablet::tool::Type::Eraser);
                    }
                    ToolEvent::Out => {
                        st.active = false;
                        st.sample.at = None;
                        self.buttons.release_all();
                    }
                    ToolEvent::Button { button_id, pressed } => {
                        // The button's number is the system's input code (BTN_STYLUS and its neighbours), which prints as plain digits.
                        if let Some(b) = format!("{button_id:?}").trim().parse::<u32>().ok().and_then(crate::penbuttons::barrel_from_evdev) {
                            self.buttons.set(b, pressed);
                        }
                    }
                    ToolEvent::Down => st.sample.touching = true,
                    ToolEvent::Up => st.sample.touching = false,
                    ToolEvent::Frame(stamp) => {
                        let t = stamp.map(|s| (s - octotablet::events::FrameTimestamp::epoch()).as_secs_f64());
                        for mut r in batch.drain(..) {
                            if let Some(t) = t {
                                // Never zero, which means "not stamped yet".
                                r.t = t.max(1e-9);
                            }
                            queue_push(&self.queue, r);
                        }
                    }
                    ToolEvent::Pose(p) => {
                        st.sample.at = Some(p.position);
                        if let Some(f) = p.pressure.get() {
                            st.sample.pressure = f.clamp(0.0, 1.0);
                        }
                        if let Some([x, y]) = p.tilt {
                            // Radians from upright, to -1..1 at lying flat.
                            let k = std::f32::consts::FRAC_2_PI;
                            st.sample.tilt = [(x * k).clamp(-1.0, 1.0), (y * k).clamp(-1.0, 1.0)];
                        }
                    }
                    _ => {}
                }
                if reading {
                    let mut r = st.sample;
                    r.t = 0.0;
                    batch.push(r);
                }
            }
            // A frame the pump cut off in the middle is stamped as it arrives.
            for r in batch {
                queue_push(&self.queue, r);
            }
        }
    }

    /// Pressure from the window system's own pen events, where there's no X11 to listen to
    /// (Windows Ink and macOS send a pen as touches with a force). Call once a frame.
    pub fn feed_touches(&self, ctx: &egui::Context) {
        let forces: Vec<f32> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Touch { force: Some(f), phase, .. } if *phase != egui::TouchPhase::End && *phase != egui::TouchPhase::Cancel => Some(*f),
                    _ => None,
                })
                .collect()
        });
        if forces.is_empty() {
            return;
        }
        let mut st = self.shared.lock().unwrap();
        // X11's own listener knows better when it's running.
        if st.problem.is_some() || st.device.is_none() {
            st.active = true;
            st.sample.touching = true;
            st.device.get_or_insert_with(|| "Pen".to_owned());
            st.levels = st.levels.max(1024);
            for f in forces {
                st.sample.pressure = f.clamp(0.0, 1.0);
                queue_push(&self.queue, st.sample);
            }
        }
    }
}

/// How pressure maps to brush strength. Shared by every pressure-driven brush setting.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PressureCurve {
    /// -1 (soft: a light touch already paints strongly) .. 1 (firm: needs a hard press).
    pub softness: f32,
    /// Output at the lightest touch, 0..1. Stops strokes thinning to nothing.
    pub minimum: f32,
}

impl Default for PressureCurve {
    fn default() -> Self {
        Self { softness: 0.0, minimum: 0.0 }
    }
}

impl PressureCurve {
    pub fn apply(&self, pressure: f32) -> f32 {
        // Exponent 0.33..3: soft bends the curve up, firm bends it down.
        let exponent = 3f32.powf(-self.softness);
        let p = pressure.clamp(0.0, 1.0).powf(exponent);
        self.minimum + (1.0 - self.minimum) * p
    }
}

/// The X thread: Linux only, since X11 and its input extension are only there. Windows and macOS
/// send a pen as touches with a force, which `feed_touches` reads instead.
#[cfg(target_os = "linux")]
mod xinput2 {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::{PenSample, PenStatus, queue_push};
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xinput::{self, ConnectionExt as _, DeviceClassData, DeviceType, Fp3232, XIEventMask};
    use x11rb::protocol::xproto::{Atom, ConnectionExt as _};

    // ---------------------------------------------------------------- the X thread

    #[derive(Clone, Copy, Default)]
    struct Axis {
        number: u16,
        min: f64,
        max: f64,
    }

    impl Axis {
        /// Maps a raw value to 0..1.
        fn unit(&self, v: f64) -> f32 {
            let span = self.max - self.min;
            if span <= 0.0 { 0.0 } else { ((v - self.min) / span).clamp(0.0, 1.0) as f32 }
        }
    }

    #[derive(Clone)]
    struct PenDevice {
        name: String,
        pressure: Axis,
        tilt: [Option<Axis>; 2],
        /// Last value of every valuator; raw events only carry the ones that changed.
        values: HashMap<u16, f64>,
    }

    #[derive(Default)]
    struct Devices {
        pens: HashMap<u16, PenDevice>,
        /// Devices that move by relative motion: real mice and touchpads.
        mice: Vec<u16>,
        /// The tablet's own keys (a pad has buttons and no pressure).
        pads: std::collections::HashSet<u16>,
    }

    struct Atoms {
        pressure: Atom,
        tilt_x: Atom,
        tilt_y: Atom,
        rel_x: Atom,
    }

    fn fp(v: Fp3232) -> f64 {
        v.integral as f64 + v.frac as f64 / 4_294_967_296.0
    }

    pub(super) fn run(shared: &Mutex<PenStatus>, queue: &Mutex<Vec<PenSample>>, buttons: &crate::penbuttons::Buttons, ctx: &egui::Context) -> anyhow::Result<()> {
        if std::env::var_os("DISPLAY").is_none() {
            anyhow::bail!("no X11 display; pen pressure needs X11 for now");
        }
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots[screen].root;
        let ver = conn.xinput_xi_query_version(2, 2)?.reply()?;
        if (ver.major_version, ver.minor_version) < (2, 1) {
            anyhow::bail!("X server has XInput {}.{}; raw events need 2.1", ver.major_version, ver.minor_version);
        }

        let intern = |name: &str| -> anyhow::Result<Atom> { Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom) };
        let atoms = Atoms {
            pressure: intern("Abs Pressure")?,
            tilt_x: intern("Abs Tilt X")?,
            tilt_y: intern("Abs Tilt Y")?,
            rel_x: intern("Rel X")?,
        };

        let mask = XIEventMask::RAW_MOTION | XIEventMask::RAW_BUTTON_PRESS | XIEventMask::RAW_BUTTON_RELEASE | XIEventMask::HIERARCHY;
        conn.xinput_xi_select_events(root, &[xinput::EventMask { deviceid: 0, mask: vec![mask] }])?.check()?;

        let mut devices = scan(&conn, &atoms)?;
        publish_devices(shared, &devices);

        loop {
            let event = conn.wait_for_event()?;
            let changed = match event {
                Event::XinputRawMotion(e) => on_raw(shared, queue, &mut devices, e.sourceid, &e.valuator_mask, &e.axisvalues, None),
                Event::XinputRawButtonPress(e) if e.detail == 1 && !devices.pads.contains(&e.sourceid) => {
                    on_raw(shared, queue, &mut devices, e.sourceid, &e.valuator_mask, &e.axisvalues, Some(true))
                }
                Event::XinputRawButtonRelease(e) if e.detail == 1 && !devices.pads.contains(&e.sourceid) => {
                    on_raw(shared, queue, &mut devices, e.sourceid, &e.valuator_mask, &e.axisvalues, Some(false))
                }
                // The barrel's buttons come from the pen's own device, the tablet's keys from its pad.
                Event::XinputRawButtonPress(e) => other_button(&devices, buttons, e.sourceid, e.detail, true),
                Event::XinputRawButtonRelease(e) => other_button(&devices, buttons, e.sourceid, e.detail, false),
                Event::XinputHierarchy(_) => {
                    devices = scan(&conn, &atoms)?;
                    publish_devices(shared, &devices);
                    true
                }
                _ => false,
            };
            if changed {
                ctx.request_repaint();
            }
        }
    }

    /// A button other than the tip: one on the pen's barrel or on the tablet's pad. True when it was one of those.
    fn other_button(devices: &Devices, buttons: &crate::penbuttons::Buttons, source: u16, detail: u32, pressed: bool) -> bool {
        let button = if devices.pads.contains(&source) {
            crate::penbuttons::express_from_x11(detail)
        } else if devices.pens.contains_key(&source) {
            crate::penbuttons::barrel_from_x11(detail)
        } else {
            None
        };
        button.is_some_and(|b| {
            buttons.set(b, pressed);
            true
        })
    }

    fn scan(conn: &impl Connection, atoms: &Atoms) -> anyhow::Result<Devices> {
        let reply = conn.xinput_xi_query_device(0u16)?.reply()?;
        let mut out = Devices::default();
        for info in reply.infos {
            if info.type_ != DeviceType::SLAVE_POINTER || !info.enabled {
                continue;
            }
            let mut pressure = None;
            let mut tilt = [None, None];
            let mut relative = false;
            for class in &info.classes {
                if let DeviceClassData::Valuator(v) = &class.data {
                    let axis = Axis { number: v.number, min: fp(v.min), max: fp(v.max) };
                    match v.label {
                        l if l == atoms.pressure => pressure = Some(axis),
                        l if l == atoms.tilt_x => tilt[0] = Some(axis),
                        l if l == atoms.tilt_y => tilt[1] = Some(axis),
                        l if l == atoms.rel_x => relative = true,
                        _ => {}
                    }
                }
            }
            let name = String::from_utf8_lossy(&info.name).into_owned();
            if let Some(pressure) = pressure {
                log::info!(
                    "pen: {name} (id {}), {} pressure levels, tilt {}",
                    info.deviceid,
                    (pressure.max - pressure.min) as u32 + 1,
                    if tilt[0].is_some() { "yes" } else { "no" }
                );
                out.pens.insert(info.deviceid, PenDevice { name, pressure, tilt, values: HashMap::new() });
            } else if relative {
                out.mice.push(info.deviceid);
            } else if name.to_lowercase().contains("pad") {
                out.pads.insert(info.deviceid);
            }
        }
        Ok(out)
    }

    fn publish_devices(shared: &Mutex<PenStatus>, devices: &Devices) {
        let mut s = shared.lock().unwrap();
        // Keep the current pen if it is still there; otherwise name any pen we have.
        let still_there = s.device.as_ref().is_some_and(|n| devices.pens.values().any(|p| &p.name == n));
        if !still_there {
            match devices.pens.values().next() {
                Some(p) => {
                    s.device = Some(p.name.clone());
                    s.levels = (p.pressure.max - p.pressure.min) as u32 + 1;
                }
                None => {
                    s.device = None;
                    s.levels = 0;
                    s.active = false;
                    s.sample = PenSample::default();
                }
            }
        }
        s.problem = if devices.pens.is_empty() { Some("no pen tablet found".into()) } else { None };
    }

    /// Returns true when anything the UI shows changed.
    fn on_raw(
        shared: &Mutex<PenStatus>,
        queue: &Mutex<Vec<PenSample>>,
        devices: &mut Devices,
        source: u16,
        mask: &[u32],
        values: &[Fp3232],
        tip: Option<bool>,
    ) -> bool {
        let Some(pen) = devices.pens.get_mut(&source) else {
            // A mouse moved: pressure no longer applies to the pointer.
            if devices.mice.contains(&source) {
                let mut s = shared.lock().unwrap();
                if s.active {
                    s.active = false;
                    s.sample.touching = false;
                    return true;
                }
            }
            return false;
        };

        // The mask is a bitset of valuator numbers; values come in the same order.
        let mut it = values.iter();
        for (word_i, word) in mask.iter().enumerate() {
            for bit in 0..32 {
                if word & (1 << bit) != 0
                    && let Some(v) = it.next()
                {
                    pen.values.insert((word_i * 32 + bit) as u16, fp(*v));
                }
            }
        }

        if tip == Some(false) {
            pen.values.insert(pen.pressure.number, pen.pressure.min);
        }

        let get = |axis: &Axis| pen.values.get(&axis.number).map(|v| axis.unit(*v));
        let pressure = get(&pen.pressure).unwrap_or(0.0);
        let tilt = pen.tilt.map(|a| a.and_then(|a| get(&a)).map_or(0.0, |u| u * 2.0 - 1.0));
        // X11's Abs Tilt X grows as the pen's top leans left, the other way to Barro's lean (which way the top points), so it's turned round.
        let tilt = [-tilt[0], tilt[1]];

        let mut s = shared.lock().unwrap();
        if s.device.as_deref() != Some(pen.name.as_str()) {
            s.device = Some(pen.name.clone());
            s.levels = (pen.pressure.max - pen.pressure.min) as u32 + 1;
        }
        s.active = true;
        s.sample.tilt = tilt;
        // The eraser end of a Wacom-style pen shows up as a device of its own.
        s.sample.eraser = pen.name.to_lowercase().contains("eraser");
        match tip {
            // Some drivers leave the last pressure in place after lift-off.
            Some(false) => {
                s.sample.touching = false;
                s.sample.pressure = 0.0;
            }
            Some(true) => {
                s.sample.touching = true;
                s.sample.pressure = pressure;
            }
            // Pressure can arrive a moment before the tip-down button, so it counts as contact too.
            None => {
                s.sample.pressure = pressure;
                s.sample.touching |= pressure > 0.0;
            }
        }
        // Each raw event is a reading of its own, with the pressure it came with.
        queue_push(queue, s.sample);
        true
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn fixed_point() {
            assert_eq!(fp(Fp3232 { integral: 3, frac: 1 << 31 }), 3.5);
            assert_eq!(fp(Fp3232 { integral: -64, frac: 0 }), -64.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_ends_and_bend() {
        let linear = PressureCurve::default();
        assert!((linear.apply(0.5) - 0.5).abs() < 1e-6);
        let soft = PressureCurve { softness: 1.0, minimum: 0.0 };
        assert!(soft.apply(0.25) > 0.5);
        let firm = PressureCurve { softness: -1.0, minimum: 0.0 };
        assert!(firm.apply(0.5) < 0.2);
        let floored = PressureCurve { softness: 0.0, minimum: 0.2 };
        assert!((floored.apply(0.0) - 0.2).abs() < 1e-6);
        assert!((floored.apply(1.0) - 1.0).abs() < 1e-6);
    }
}
