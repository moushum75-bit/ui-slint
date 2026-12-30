//! PNG files for snapshots and the gallery (the `png` crate, nothing else).
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::Path;

/// Save RGBA8 pixels as a PNG.
pub fn save_rgba(path: &Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(|e| e.to_string())?;
    wr.write_image_data(rgba).map_err(|e| e.to_string())?;
    wr.finish().map_err(|e| e.to_string())
}

/// Load a PNG as RGBA8: (width, height, pixels).
pub fn load_rgba(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut dec = png::Decoder::new(BufReader::new(file));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut rd = dec.read_info().map_err(|e| e.to_string())?;
    let size = rd.output_buffer_size().ok_or("image too large")?;
    let mut buf = vec![0u8; size];
    let info = rd.next_frame(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(info.buffer_size());
    let (w, h) = (info.width, info.height);
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return Err("indexed PNG not expanded".into()),
    };
    Ok((w, h, rgba))
}

/// Shrink RGBA pixels to fit inside tw x th (box average, keeps the aspect ratio).
pub fn shrink(w: u32, h: u32, rgba: &[u8], tw: u32, th: u32) -> (u32, u32, Vec<u8>) {
    let f = (w as f32 / tw as f32).max(h as f32 / th as f32).max(1.0);
    let (nw, nh) = (((w as f32 / f) as u32).max(1), ((h as f32 / f) as u32).max(1));
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    for y in 0..nh {
        let (y0, y1) = ((y as f32 * f) as u32, (((y + 1) as f32 * f) as u32).clamp(1, h).max((y as f32 * f) as u32 + 1).min(h));
        for x in 0..nw {
            let (x0, x1) = ((x as f32 * f) as u32, (((x + 1) as f32 * f) as u32).max((x as f32 * f) as u32 + 1).min(w));
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let i = ((yy * w + xx) * 4) as usize;
                    for c in 0..4 {
                        acc[c] += rgba[i + c] as u32;
                    }
                    n += 1;
                }
            }
            let o = ((y * nw + x) * 4) as usize;
            for c in 0..4 {
                out[o + c] = (acc[c] / n.max(1)) as u8;
            }
        }
    }
    (nw, nh, out)
}

/// Cut the rectangle x, y, cw x ch (in pixels, clamped to the picture) out of RGBA pixels.
pub fn crop(w: u32, h: u32, rgba: &[u8], x: u32, y: u32, cw: u32, ch: u32) -> (u32, u32, Vec<u8>) {
    let x = x.min(w.saturating_sub(1));
    let y = y.min(h.saturating_sub(1));
    let cw = cw.clamp(1, w - x);
    let ch = ch.clamp(1, h - y);
    let mut out = Vec::with_capacity((cw * ch * 4) as usize);
    for row in y..y + ch {
        let a = ((row * w + x) * 4) as usize;
        out.extend_from_slice(&rgba[a..a + (cw * 4) as usize]);
    }
    (cw, ch, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_cuts_the_rectangle() {
        let (w, h) = (8u32, 6u32);
        let px: Vec<u8> = (0..w * h).flat_map(|i| [(i % w) as u8, (i / w) as u8, 0, 255]).collect();
        let (cw, ch, out) = crop(w, h, &px, 2, 1, 3, 2);
        assert_eq!((cw, ch, out.len()), (3, 2, 24));
        assert_eq!(&out[0..2], &[2, 1]);
        assert_eq!(&out[12..14], &[2, 2]);
        assert_eq!(crop(w, h, &px, 6, 5, 100, 100).0, 2); // clamped to the picture
    }

    #[test]
    fn png_round_trip_and_shrink() {
        let (w, h) = (64u32, 40u32);
        let px: Vec<u8> = (0..w * h).flat_map(|i| [(i % 251) as u8, (i % 13) as u8 * 10, 200, 255]).collect();
        let path = std::env::temp_dir().join(format!("freqmon_png_{}.png", std::process::id()));
        save_rgba(&path, w, h, &px).unwrap();
        let (w2, h2, back) = load_rgba(&path).unwrap();
        assert_eq!((w2, h2), (w, h));
        assert_eq!(back, px);
        let (tw, th, small) = shrink(w, h, &back, 16, 16);
        assert_eq!((tw, th), (16, 10));
        assert_eq!(small.len(), (tw * th * 4) as usize);
        assert!(load_rgba(Path::new("/nonexistent.png")).is_err());
        let _ = std::fs::remove_file(path);
    }
}
