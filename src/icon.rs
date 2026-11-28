//! The app icon, drawn from its SVG so there is one source and no hand-made rasters.
//!
//! `assets/icon/barro.svg` is the full mark; `barro-small.svg` is the same mark with a bolder stroke and
//! fewer steps of tone, for sizes where the full one turns to mush (16 to 32 px).

use resvg::{tiny_skia, usvg};

const FULL: &str = include_str!("../assets/icon/barro.svg");
const SMALL: &str = include_str!("../assets/icon/barro-small.svg");

/// At or below this many pixels the small cut is used.
pub const SMALL_CUT_MAX: u32 = 32;
/// What the window gets: window managers scale it for the taskbar and title bar themselves. Not bigger than this: on X11 a
/// 256 px icon is one request past what a plain X connection takes, so the property silently stays empty.
pub const WINDOW_SIZE: u32 = 128;

/// The icon rendered `size` pixels square, as straight (not premultiplied) RGBA, row by row.
pub fn render_rgba(size: u32) -> Vec<u8> {
    let mut pixmap = render_pixmap(size);
    // tiny-skia works in premultiplied alpha; windowing systems want straight.
    for p in pixmap.pixels_mut() {
        let c = p.demultiply();
        *p = tiny_skia::PremultipliedColorU8::from_rgba(c.red(), c.green(), c.blue(), c.alpha()).unwrap_or(*p);
    }
    pixmap.take()
}

/// The icon as PNG bytes, for the .ico and .icns writers (the examples/render_icons.rs tool; the app itself never needs it).
#[allow(dead_code)]
pub fn render_png(size: u32) -> Vec<u8> {
    render_pixmap(size).encode_png().expect("an in-memory PNG encode can't fail")
}

fn render_pixmap(size: u32) -> tiny_skia::Pixmap {
    let svg = if size <= SMALL_CUT_MAX { SMALL } else { FULL };
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).expect("the bundled icon SVG parses");
    let mut pixmap = tiny_skia::Pixmap::new(size, size).expect("icon size is non-zero");
    let scale = size as f32 / tree.size().width();
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    pixmap
}

/// The window and taskbar icon.
pub fn window_icon() -> egui::IconData {
    egui::IconData { rgba: render_rgba(WINDOW_SIZE), width: WINDOW_SIZE, height: WINDOW_SIZE }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(rgba: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    #[test]
    fn full_and_small_cuts_render_a_round_icon_with_clear_corners() {
        for size in [16, 32, 48, 256] {
            let rgba = render_rgba(size);
            assert_eq!(rgba.len(), (size * size * 4) as usize);
            assert_eq!(pixel(&rgba, size, 0, 0)[3], 0, "corner is transparent at {size}");
            assert_eq!(pixel(&rgba, size, size / 2, size / 2)[3], 255, "centre is solid at {size}");
        }
    }

    #[test]
    fn straight_alpha_keeps_the_colour_of_edge_pixels() {
        // A premultiplied buffer would show dark fringes: edge pixels would be darker than the clay.
        let rgba = render_rgba(256);
        let rim = pixel(&rgba, 256, 128, 17);
        assert!(rim[3] > 0 && rim[0] > 0x40, "edge pixel {rim:?} should keep the rim colour, not be darkened");
    }

    #[test]
    fn window_icon_stays_within_what_x11_takes_in_one_request() {
        assert!(WINDOW_SIZE <= 128);
        let icon = window_icon();
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
    }

    #[test]
    fn png_output_is_a_png() {
        assert_eq!(&render_png(64)[..8], b"\x89PNG\r\n\x1a\n");
    }
}
