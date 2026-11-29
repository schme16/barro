//! Saving a picture or a turntable of the sculpt: the sizes it can be, the tiles a big picture is drawn in, the pieces of the picture
//! that need working out on the processor (a transparent background's edges, the turntable's angles, ffmpeg's command line), and
//! none of the drawing, which is `renderer/piece.rs` (raster) and `raytrace.rs` (ray-traced). Nothing here needs a card.

use std::path::{Path, PathBuf};

use glam::Mat4;
use rayon::prelude::*;

/// The longest side a picture can have: 8K.
pub const MAX_SIDE: u32 = 8192;
/// The longest side of a piece drawn at once (a picture past it is drawn in tiles, so a card's own limit and its memory never decide the size).
pub const TILE: u32 = 2048;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Background {
    /// The colour behind the model in the view (a light grey for the silhouette).
    Studio,
    /// Nothing behind the model: the picture has an alpha channel and the model's edges fade into it.
    Transparent,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Engine {
    /// The view's own drawing, at any size.
    Raster,
    /// The path tracer: soft shadows, bounce light and occlusion, a pass of samples at a time.
    Traced,
}

/// How big the picture is: so many times the window's size, or a size of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    Times(u32),
    Set(u32, u32),
}

impl Size {
    pub const PRESETS: [(&'static str, u32, u32); 4] = [("Full HD, 1920 x 1080", 1920, 1080), ("4K, 3840 x 2160", 3840, 2160), ("6K, 5760 x 3240", 5760, 3240), ("8K, 7680 x 4320", 7680, 4320)];

    /// The picture's width and height in pixels for a window of `window` pixels: never more than `MAX_SIDE` a side (a window times four
    /// that would be, keeps its shape and comes down to fit), never nought.
    pub fn pixels(self, window: [u32; 2]) -> [u32; 2] {
        let [w, h] = match self {
            Size::Times(k) => [window[0].max(1) * k.clamp(1, 4), window[1].max(1) * k.clamp(1, 4)],
            Size::Set(w, h) => [w.max(1), h.max(1)],
        };
        let over = (w.max(h) as f32 / MAX_SIDE as f32).max(1.0);
        [((w as f32 / over).round() as u32).clamp(1, MAX_SIDE), ((h as f32 / over).round() as u32).clamp(1, MAX_SIDE)]
    }
}

/// A rectangle of the picture, drawn on its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Tile {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// The picture cut into tiles of at most `max` a side, as even as it can be (7680 by 4320 at 2048 is 4 by 3 tiles of 1920 by 1440),
/// row by row from the top left.
pub fn tiles(size: [u32; 2], max: u32) -> Vec<Tile> {
    let cut = |len: u32| -> Vec<(u32, u32)> {
        let n = len.div_ceil(max.max(1)).max(1);
        (0..n).map(|i| (len * i / n, len * (i + 1) / n - len * i / n)).collect()
    };
    let (cols, rows) = (cut(size[0]), cut(size[1]));
    rows.iter().flat_map(|&(y, h)| cols.iter().map(move |&(x, w)| Tile { x, y, w, h })).collect()
}

/// What to multiply the view's clip coordinates by so that only `tile` of the picture fills the target: the picture's own view and
/// projection, then this, and the tile is drawn as the picture would show it there, pixel for pixel.
pub fn tile_clip(size: [u32; 2], tile: Tile) -> Mat4 {
    let (w, h) = (size[0] as f32, size[1] as f32);
    let (tw, th) = (tile.w as f32, tile.h as f32);
    // The tile's middle and half-width in clip space (x to the right, y up while the picture's rows go down).
    let (cx, cy) = ((2.0 * tile.x as f32 + tw) / w - 1.0, 1.0 - (2.0 * tile.y as f32 + th) / h);
    let (sx, sy) = (w / tw, h / th);
    Mat4::from_cols_array(&[sx, 0.0, 0.0, 0.0, 0.0, sy, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -cx * sx, -cy * sy, 0.0, 1.0])
}

fn decode(b: u8) -> f32 {
    let c = b as f32 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn encode(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round() as u8
}

/// A picture drawn on nothing comes out premultiplied: where a pixel is part model and part nothing the colour has been averaged with
/// black (in light, which is what the card's resolve of an sRGB target does), so its colour is turned back to the model's own and the
/// alpha says how much of the pixel it is. Opaque and empty pixels are left as they are.
pub fn unpremultiply(rgba: &mut [u8]) {
    rgba.par_chunks_mut(1 << 16).for_each(|chunk| {
        for px in chunk.chunks_exact_mut(4) {
            let a = px[3];
            if a == 255 {
                continue;
            }
            if a == 0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
                continue;
            }
            let k = 255.0 / a as f32;
            for c in &mut px[..3] {
                *c = encode(decode(*c) * k);
            }
        }
    });
}

/// How far round the up axis frame `k` of `n` is, in radians: frame 0 is the view as it stands, and the last frame stops one step short
/// of the start, so the clip loops without holding still.
pub fn turn_of(k: u32, n: u32) -> f32 {
    std::f32::consts::TAU * k as f32 / n.max(1) as f32
}

/// Video wants even sides.
pub fn even(size: [u32; 2]) -> [u32; 2] {
    [(size[0] + 1) & !1, (size[1] + 1) & !1]
}

/// `name` as a program on the path, if there is one.
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join(name)).find(|p| is_program(p))
}

fn is_program(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// ffmpeg's arguments for frames of raw RGBA on its standard input: an MP4 the usual players open (H.264, 4:2:0).
pub fn ffmpeg_args(size: [u32; 2], fps: u32, out: &Path) -> Vec<String> {
    let s = |x: &str| x.to_string();
    vec![
        s("-y"), s("-loglevel"), s("error"), s("-f"), s("rawvideo"), s("-pix_fmt"), s("rgba"), s("-s"), format!("{}x{}", size[0], size[1]), s("-r"), fps.to_string(), s("-i"), s("-"), s("-an"), s("-c:v"), s("libx264"), s("-preset"), s("medium"), s("-crf"), s("17"), s("-pix_fmt"), s("yuv420p"), s("-movflags"), s("+faststart"), out.to_string_lossy().into_owned(),
    ]
}

/// The name of the folder a turntable's frames go in when there's no ffmpeg: the movie's name without its extension.
pub fn sequence_dir(movie: &Path) -> PathBuf {
    movie.with_extension("")
}

/// The path of frame `k` (counting from one) in a sequence folder.
pub fn frame_path(dir: &Path, k: u32) -> PathBuf {
    let stem = dir.file_name().map_or_else(|| "turntable".to_string(), |s| s.to_string_lossy().into_owned());
    dir.join(format!("{stem}_{k:04}.png"))
}

/// Writes a PNG of RGBA bytes (`size` wide and high), a file at a time: nothing is left half written.
pub fn write_png(path: &Path, size: [u32; 2], rgba: &[u8]) -> anyhow::Result<()> {
    let png = crate::io::png::encode(size[0], size[1], rgba)?;
    crate::io::atomic::write(path, false, |w| {
        use std::io::Write;
        w.write_all(&png)?;
        Ok(())
    })
}

/// Adds `ext` to a path that has none of its own.
pub fn with_extension(p: PathBuf, ext: &str) -> PathBuf {
    if p.extension().is_some() { p } else { p.with_extension(ext) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec4;

    #[test]
    fn a_size_is_a_multiple_of_the_window_or_its_own_and_never_past_8k() {
        assert_eq!(Size::Times(2).pixels([1000, 600]), [2000, 1200]);
        assert_eq!(Size::Times(1).pixels([0, 0]), [1, 1]);
        // Four times a big window comes down to fit, keeping its shape.
        let [w, h] = Size::Times(4).pixels([3000, 1500]);
        assert_eq!(w, MAX_SIDE);
        assert!((h as f32 / w as f32 - 0.5).abs() < 0.001);
        assert_eq!(Size::Set(7680, 4320).pixels([10, 10]), [7680, 4320]);
        assert_eq!(Size::Set(20000, 100).pixels([10, 10])[0], MAX_SIDE);
    }

    #[test]
    fn tiles_cover_the_picture_once_and_none_is_over_the_limit() {
        for size in [[7680, 4320], [8192, 8192], [2048, 2048], [2049, 10], [1, 1], [1920, 1080]] {
            let t = tiles(size, TILE);
            let mut seen = vec![0u8; (size[0] * size[1]) as usize];
            for tile in &t {
                assert!(tile.w <= TILE && tile.h <= TILE && tile.w > 0 && tile.h > 0);
                for y in tile.y..tile.y + tile.h {
                    for x in tile.x..tile.x + tile.w {
                        seen[(y * size[0] + x) as usize] += 1;
                    }
                }
            }
            assert!(seen.iter().all(|&n| n == 1), "{size:?}");
        }
        assert_eq!(tiles([7680, 4320], TILE).len(), 12);
        assert_eq!(tiles([1920, 1080], TILE).len(), 1);
    }

    #[test]
    fn a_tile_fills_its_target_with_the_part_of_the_picture_it_is() {
        let size = [800, 400];
        let tile = Tile { x: 200, y: 100, w: 400, h: 200 };
        let m = tile_clip(size, tile);
        // The picture's pixel (x, y) is the clip point ((x / w) * 2 - 1, 1 - (y / h) * 2); in the tile it should land at the tile's own place.
        let at = |px: f32, py: f32| {
            let c = m * Vec4::new(px / 800.0 * 2.0 - 1.0, 1.0 - py / 400.0 * 2.0, 0.3, 1.0);
            ((c.x + 1.0) * 0.5 * 400.0, (1.0 - c.y) * 0.5 * 200.0, c.z, c.w)
        };
        let (x, y, z, w) = at(200.0, 100.0);
        assert!(x.abs() < 1e-3 && y.abs() < 1e-3 && (z - 0.3).abs() < 1e-6 && (w - 1.0).abs() < 1e-6);
        let (x, y, ..) = at(600.0, 300.0);
        assert!((x - 400.0).abs() < 1e-2 && (y - 200.0).abs() < 1e-2);
        let (x, y, ..) = at(350.0, 250.0);
        assert!((x - 150.0).abs() < 1e-2 && (y - 150.0).abs() < 1e-2);
        // The whole picture as one tile is no change at all.
        let whole = tile_clip(size, Tile { x: 0, y: 0, w: 800, h: 400 });
        assert!(whole.abs_diff_eq(Mat4::IDENTITY, 1e-6));
    }

    #[test]
    fn an_edge_pixel_gets_its_colour_back_and_the_rest_is_left_alone() {
        // Half of a pixel is model of linear 0.5: the card stores 0.25 in light (as sRGB) with half alpha.
        let mut px = [encode(0.25), encode(0.25), encode(0.25), 128, 10, 20, 30, 255, 7, 7, 7, 0];
        unpremultiply(&mut px);
        let back = decode(px[0]);
        assert!((back - 0.25 * 255.0 / 128.0).abs() < 0.01, "{back}");
        assert_eq!(&px[4..8], &[10, 20, 30, 255]);
        assert_eq!(&px[8..12], &[0, 0, 0, 0]);
    }

    #[test]
    fn the_turntable_goes_once_round_and_stops_short_of_the_start() {
        assert_eq!(turn_of(0, 120), 0.0);
        assert!((turn_of(60, 120) - std::f32::consts::PI).abs() < 1e-5);
        assert!(turn_of(119, 120) < std::f32::consts::TAU);
    }

    #[test]
    fn video_sides_are_even_and_sequences_are_named_after_the_movie() {
        assert_eq!(even([1921, 1080]), [1922, 1080]);
        let dir = sequence_dir(Path::new("/tmp/pics/clay turntable.mp4"));
        assert_eq!(dir, Path::new("/tmp/pics/clay turntable"));
        assert_eq!(frame_path(&dir, 7), Path::new("/tmp/pics/clay turntable/clay turntable_0007.png"));
        let args = ffmpeg_args([1920, 1080], 30, Path::new("/tmp/a.mp4"));
        assert!(args.windows(2).any(|w| w[0] == "-s" && w[1] == "1920x1080"));
        assert_eq!(args.last().unwrap(), "/tmp/a.mp4");
    }
}
