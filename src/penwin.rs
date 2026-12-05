//! Pen pressure, tilt, the barrel button and the eraser end on Windows, from the Pointer Input API.
//!
//! winit hands a pen to the view as a mouse, so there's no pressure in what egui sees. This listens in front of winit's
//! own window procedure (a window subclass, set up from the window's thread), reads the pen's info for each pointer
//! message, and passes every message on untouched, so the pen still moves the pointer and clicks as before. A pen
//! can send several readings between two messages, and `GetPointerPenInfoHistory` has all of them, so a fast stroke
//! gets each one's pressure. What the numbers mean is in `pennative.rs`.

use crate::pennative::{Frame, Sink, WinPen};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::Pointer::{GetPointerPenInfoHistory, GetPointerType, POINTER_PEN_INFO};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{PT_PEN, WM_NCDESTROY, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN, WM_POINTERLEAVE, WM_POINTERUP, WM_POINTERUPDATE};

/// Any number: it says which of this window's subclasses is ours.
const SUBCLASS_ID: usize = 0xBA_220;
/// The most readings one message's history is read for (a message holds far fewer; the system keeps up to 64).
const HISTORY_MAX: usize = 64;

/// Starts listening on this window. Call on the window's thread, once.
pub fn attach(hwnd: isize, sink: Sink) -> bool {
    let data = Box::into_raw(Box::new(sink)) as usize;
    // Safety: the window is ours and this is its thread; the box lives until the window is destroyed (`WM_NCDESTROY` below).
    let ok = unsafe { SetWindowSubclass(hwnd as HWND, Some(subclass), SUBCLASS_ID, data) } != 0;
    if !ok {
        drop(unsafe { Box::from_raw(data as *mut Sink) });
    }
    ok
}

unsafe extern "system" fn subclass(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, data: usize) -> LRESULT {
    let sink = unsafe { &*(data as *const Sink) };
    match msg {
        WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP => {
            // The low word of wParam is the pointer's number.
            let id = (wparam & 0xffff) as u32;
            let mut kind = 0;
            if unsafe { GetPointerType(id, &mut kind) } != 0 && kind == PT_PEN {
                let frames = read_history(id);
                if !frames.is_empty() {
                    sink.push(&frames);
                }
            }
        }
        // The pen left the window, or the window lost it.
        WM_POINTERLEAVE | WM_POINTERCAPTURECHANGED => {
            let id = (wparam & 0xffff) as u32;
            let mut kind = 0;
            if unsafe { GetPointerType(id, &mut kind) } != 0 && kind == PT_PEN {
                sink.push(&[Frame { in_range: false, ..Default::default() }]);
            }
        }
        WM_NCDESTROY => {
            unsafe { RemoveWindowSubclass(hwnd, Some(subclass), SUBCLASS_ID) };
            drop(unsafe { Box::from_raw(data as *mut Sink) });
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// Every reading since the last message for this pen, oldest first (the system lists them newest first).
fn read_history(id: u32) -> Vec<Frame> {
    let mut infos: Vec<POINTER_PEN_INFO> = vec![unsafe { std::mem::zeroed() }; HISTORY_MAX];
    let mut count = HISTORY_MAX as u32;
    if unsafe { GetPointerPenInfoHistory(id, &mut count, infos.as_mut_ptr()) } == 0 {
        return Vec::new();
    }
    infos.truncate(count as usize);
    infos
        .iter()
        .rev()
        .map(|i| {
            WinPen { pointer_flags: i.pointerInfo.pointerFlags, pen_flags: i.penFlags, pen_mask: i.penMask, pressure: i.pressure, tilt_x: i.tiltX, tilt_y: i.tiltY, time_ms: i.pointerInfo.dwTime }.frame()
        })
        .collect()
}
