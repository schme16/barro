//! File pickers that open over Barro's window. The desktop's picker has no idea which window
//! asked for it unless told, and without that it can open behind the app.

use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle, WindowHandle};
use std::sync::OnceLock;

/// Barro's window, kept for every picker: some open from threads, so it lives here.
#[derive(Clone, Copy)]
struct Parent {
    window: RawWindowHandle,
    display: RawDisplayHandle,
}

// Safety: the handles name the app's one window and display, which live as long as the app;
// pickers only pass them on to the desktop.
unsafe impl Send for Parent {}
unsafe impl Sync for Parent {}

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // Safety: as above.
        Ok(unsafe { WindowHandle::borrow_raw(self.window) })
    }
}

impl HasDisplayHandle for Parent {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // Safety: as above.
        Ok(unsafe { DisplayHandle::borrow_raw(self.display) })
    }
}

static PARENT: OnceLock<Parent> = OnceLock::new();

/// Note the app's window, once it has one: called each frame, cheap after the first.
pub fn remember_window(frame: &eframe::Frame) {
    if PARENT.get().is_some() {
        return;
    }
    if let (Ok(w), Ok(d)) = (frame.window_handle(), frame.display_handle()) {
        let _ = PARENT.set(Parent { window: w.as_raw(), display: d.as_raw() });
    }
}

/// A file dialog that opens over Barro's window.
pub fn file() -> rfd::FileDialog {
    let dialog = rfd::FileDialog::new();
    match PARENT.get() {
        Some(p) => dialog.set_parent(p),
        None => dialog,
    }
}
