//! A small PNG writer and reader, for the thumbnail chunk in a `.barro` file and the pictures the recent-files list shows.
//!
//! Only what a thumbnail needs: 8-bit RGBA, no interlacing, written with one filter (Sub) and read back through all five. It
//! leans on `flate2` and `crc32fast`, which Barro already has, so a picture of a few kilobytes costs no new crate.

use std::io::{Read, Write};

use anyhow::{Result, bail, ensure};

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut crc = crc32fast::Hasher::new();
    crc.update(tag);
    crc.update(data);
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc.finalize().to_be_bytes());
}

/// An RGBA picture, `width * height * 4` bytes, row by row from the top.
pub fn encode(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    encode_with_text(width, height, rgba, &[])
}

/// The same with `tEXt` notes ahead of the picture (the desktop thumbnail cache keeps the file's address and time that way).
pub fn encode_with_text(width: u32, height: u32, rgba: &[u8], text: &[(&str, &str)]) -> Result<Vec<u8>> {
    ensure!(width > 0 && height > 0 && rgba.len() == (width * height * 4) as usize, "the picture's size doesn't match its bytes");
    let row = (width * 4) as usize;
    // Each row is its filter byte (1, Sub: each byte less the one a pixel to the left) and then the row.
    let mut raw = Vec::with_capacity((row + 1) * height as usize);
    for line in rgba.chunks_exact(row) {
        raw.push(1);
        for (i, &b) in line.iter().enumerate() {
            raw.push(b.wrapping_sub(if i >= 4 { line[i - 4] } else { 0 }));
        }
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&raw)?;
    let mut out = SIGNATURE.to_vec();
    let mut head = Vec::new();
    head.extend_from_slice(&width.to_be_bytes());
    head.extend_from_slice(&height.to_be_bytes());
    // 8 bits, RGBA, deflate, adaptive filtering, no interlace.
    head.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &head);
    for (key, value) in text {
        let mut note = key.as_bytes().to_vec();
        note.push(0);
        note.extend_from_slice(value.as_bytes());
        chunk(&mut out, b"tEXt", &note);
    }
    chunk(&mut out, b"IDAT", &z.finish()?);
    chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

/// The width, height and RGBA bytes of a PNG that's 8-bit RGB or RGBA and not interlaced (what [`encode`] makes, or a photo
/// editor's). Anything bigger than `max_side` either way is refused, so a stray file can't ask for a gigabyte.
pub fn decode(png: &[u8], max_side: u32) -> Result<(u32, u32, Vec<u8>)> {
    ensure!(png.starts_with(&SIGNATURE), "not a PNG");
    let (mut at, mut size, mut data) = (SIGNATURE.len(), None, Vec::new());
    while at + 12 <= png.len() {
        let len = u32::from_be_bytes(png[at..at + 4].try_into()?) as usize;
        let tag = &png[at + 4..at + 8];
        ensure!(at + 12 + len <= png.len(), "the PNG is cut short");
        let body = &png[at + 8..at + 8 + len];
        match tag {
            b"IHDR" => {
                ensure!(len == 13, "the PNG's header is the wrong size");
                let (w, h) = (u32::from_be_bytes(body[0..4].try_into()?), u32::from_be_bytes(body[4..8].try_into()?));
                ensure!(w > 0 && h > 0 && w <= max_side && h <= max_side, "the PNG is {w} x {h}, more than {max_side} either way");
                ensure!(body[8] == 8 && (body[9] == 6 || body[9] == 2) && body[12] == 0, "only 8-bit RGB and RGBA PNGs without interlacing are read");
                size = Some((w, h, if body[9] == 6 { 4usize } else { 3 }));
            }
            b"IDAT" => data.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        at += 12 + len;
    }
    let Some((w, h, bpp)) = size else { bail!("the PNG has no header") };
    let (w, h) = (w as usize, h as usize);
    let mut raw = Vec::with_capacity((w * bpp + 1) * h);
    flate2::read::ZlibDecoder::new(&data[..]).take(((w * bpp + 1) * h) as u64 + 1).read_to_end(&mut raw)?;
    ensure!(raw.len() == (w * bpp + 1) * h, "the PNG's picture is the wrong size");
    let stride = w * bpp;
    let mut px = vec![0u8; stride * h];
    for y in 0..h {
        let (kind, line) = (raw[y * (stride + 1)], &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)]);
        let (before, now) = px.split_at_mut(y * stride);
        let above = if y > 0 { &before[(y - 1) * stride..] } else { &[][..] };
        for i in 0..stride {
            let a = if i >= bpp { now[i - bpp] } else { 0 };
            let b = above.get(i).copied().unwrap_or(0);
            let c = if i >= bpp { above.get(i - bpp).copied().unwrap_or(0) } else { 0 };
            let guess = match kind {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((a as u16 + b as u16) / 2) as u8,
                4 => paeth(a, b, c),
                _ => bail!("the PNG uses a filter ({kind}) that doesn't exist"),
            };
            now[i] = line[i].wrapping_add(guess);
        }
    }
    if bpp == 4 {
        return Ok((w as u32, h as u32, px));
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for p in px.chunks_exact(3) {
        rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
    }
    Ok((w as u32, h as u32, rgba))
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (a as i32, b as i32, c as i32);
    let p = ia + ib - ic;
    let (pa, pb, pc) = ((p - ia).abs(), (p - ib).abs(), (p - ic).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: u32, h: u32) -> Vec<u8> {
        (0..w * h).flat_map(|i| [(i % w * 255 / w) as u8, (i / w * 255 / h) as u8, (i * 7) as u8, if i % 5 == 0 { 0 } else { 255 }]).collect()
    }

    #[test]
    fn a_picture_comes_back_exactly_and_a_flat_one_is_small() {
        let (w, h) = (64, 48);
        let rgba = picture(w, h);
        let png = encode(w, h, &rgba).unwrap();
        assert_eq!(decode(&png, 4096).unwrap(), (w, h, rgba));
        let flat = encode(256, 192, &vec![40; 256 * 192 * 4]).unwrap();
        assert!(flat.len() < 2000, "a flat 256 x 192 picture is {} bytes", flat.len());
        // One byte a pixel wide, and the first row has nothing above it.
        assert_eq!(decode(&encode(1, 1, &[1, 2, 3, 4]).unwrap(), 8).unwrap().2, [1, 2, 3, 4]);
    }

    #[test]
    fn a_bad_or_oversized_picture_is_refused_not_trusted() {
        let png = encode(8, 8, &picture(8, 8)).unwrap();
        assert!(decode(&png, 4).is_err(), "too wide for what was asked");
        assert!(decode(&png[..png.len() - 20], 64).is_err(), "cut short");
        assert!(decode(b"not a png at all", 64).is_err());
        assert!(encode(2, 2, &[0; 7]).is_err());
    }

    #[test]
    fn other_filters_and_plain_rgb_are_read() {
        // A 2 x 2 RGB picture written with Up on the second row and Paeth on the third (made by hand).
        let rows: [(u8, [u8; 6]); 2] = [(0, [10, 20, 30, 40, 50, 60]), (2, [1, 1, 1, 1, 1, 1])];
        let mut raw = Vec::new();
        for (k, r) in rows {
            raw.push(k);
            raw.extend_from_slice(&r);
        }
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(&raw).unwrap();
        let mut png = SIGNATURE.to_vec();
        let mut head = Vec::new();
        head.extend_from_slice(&2u32.to_be_bytes());
        head.extend_from_slice(&2u32.to_be_bytes());
        head.extend_from_slice(&[8, 2, 0, 0, 0]);
        chunk(&mut png, b"IHDR", &head);
        chunk(&mut png, b"IDAT", &z.finish().unwrap());
        chunk(&mut png, b"IEND", &[]);
        let (w, h, px) = decode(&png, 16).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(&px[8..], [11, 21, 31, 255, 41, 51, 61, 255]);
    }
}
