//! Pen pressure, tilt, the barrel buttons and the eraser end on macOS, from AppKit's tablet events.
//!
//! winit gives the view a pen as a mouse. A tablet's mouse events carry the pen's fields too (pressure, tilt, which
//! buttons are down), and its proximity events say when the pen comes into range and which end it is. A local event
//! monitor sees them before the window does and hands every event back unchanged, so the pen moves the pointer and
//! clicks as before. What the numbers mean is in `pennative.rs`.

use crate::pennative::{MacEvent, MacPen, Sink};
use block2::RcBlock;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventSubtype, NSEventType};
use std::ptr::NonNull;

/// Starts listening. Call on the main thread, once; the monitor lives as long as the app.
pub fn attach(sink: Sink) -> bool {
    let mask = NSEventMask::LeftMouseDown
        | NSEventMask::LeftMouseUp
        | NSEventMask::LeftMouseDragged
        | NSEventMask::RightMouseDown
        | NSEventMask::RightMouseUp
        | NSEventMask::RightMouseDragged
        | NSEventMask::OtherMouseDown
        | NSEventMask::OtherMouseUp
        | NSEventMask::OtherMouseDragged
        | NSEventMask::MouseMoved
        | NSEventMask::TabletPoint
        | NSEventMask::TabletProximity;
    let pen = std::cell::RefCell::new(MacPen::default());
    let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // Safety: AppKit gives the monitor a live event, and takes the same one back.
        let e = unsafe { event.as_ref() };
        if let Some(m) = read(e) {
            sink.push(&[pen.borrow_mut().frame(m)]);
        }
        event.as_ptr()
    });
    // Safety: the block returns the event it was given, which is a valid pointer.
    let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handler) };
    // AppKit keeps its own copy of the block; the monitor stays for good, so it's never removed.
    let ok = monitor.is_some();
    std::mem::forget(monitor);
    ok
}

/// The pen's part of an event, if the event came from a pen.
fn read(e: &NSEvent) -> Option<MacEvent> {
    let ty = e.r#type();
    let proximity = || MacEvent::Proximity { entering: e.isEnteringProximity(), device_type: e.pointingDeviceType().0 as u64 };
    if ty == NSEventType::TabletProximity {
        return Some(proximity());
    }
    // `subtype` is only for mouse events; asking any other kind raises an exception.
    let mouse = [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp, NSEventType::LeftMouseDragged, NSEventType::RightMouseDown, NSEventType::RightMouseUp, NSEventType::RightMouseDragged, NSEventType::OtherMouseDown, NSEventType::OtherMouseUp, NSEventType::OtherMouseDragged, NSEventType::MouseMoved].contains(&ty);
    if mouse && e.subtype() == NSEventSubtype::TabletProximity {
        return Some(proximity());
    }
    if ty != NSEventType::TabletPoint && !(mouse && e.subtype() == NSEventSubtype::TabletPoint) {
        return None;
    }
    let tilt = e.tilt();
    Some(MacEvent::Point { pressure: e.pressure(), tilt: [tilt.x, tilt.y], button_mask: e.buttonMask().0 as u64, timestamp: e.timestamp() })
}
