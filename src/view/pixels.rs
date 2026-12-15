use crate::device::Platform;
use crate::terminal::kitty::Image;

/// Rounded like the hardware: iPhones ~55pt on 402, iPads ~18 on 820. Android's
/// and Vega's UI assume square corners, so they round just a little. Follows the short side.
pub fn corner_radius(width: usize, height: usize, platform: Platform) -> f64 {
    let short = width.min(height) as f64;
    if platform != Platform::Ios {
        return 0.035 * short;
    }
    (if short / (width.max(height) as f64) < 0.6 { 0.137 } else { 0.022 }) * short
}

pub fn corner_mask(r: usize) -> Vec<u8> {
    let mut m = vec![0u8; r * r];
    let rf = r as f64;
    for y in 0..r {
        for x in 0..r {
            let d = (rf - (x as f64 + 0.5)).hypot(rf - (y as f64 + 0.5));
            m[y * r + x] = ((rf - d + 0.5).clamp(0.0, 1.0) * 255.0) as u8;
        }
    }
    m
}

const PARALLEL_PIXELS: usize = 200_000;

/// Transparent corners let the pane show through whatever its colour.
/// Large frames convert in bands on up to four threads.
pub fn to_rgba(pix: &[u8], width: usize, height: usize, stride: usize, mask: &[u8], r: usize, out: Option<Vec<u8>>) -> Vec<u8> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4);
    let mut dst = match out {
        Some(o) if o.len() == width * height * 4 => o,
        _ => vec![0u8; width * height * 4],
    };
    let convert = |rows: std::ops::Range<usize>, band: &mut [u8]| {
        for (y, d) in rows.zip(band.chunks_exact_mut(width * 4)) {
            let s = &pix[y * stride..y * stride + width * 4];
            for (px, o) in s.as_chunks::<4>().0.iter().zip(d.as_chunks_mut::<4>().0.iter_mut()) {
                o[0] = px[2];
                o[1] = px[1];
                o[2] = px[0];
                o[3] = 255;
            }
        }
    };
    if width * height >= PARALLEL_PIXELS && threads > 1 && height >= threads {
        let per = height.div_ceil(threads);
        std::thread::scope(|sc| {
            for (i, band) in dst.chunks_mut(per * width * 4).enumerate() {
                let rows = i * per..(i * per + per).min(height);
                let convert = &convert;
                sc.spawn(move || convert(rows, band));
            }
        });
    } else {
        convert(0..height, &mut dst);
    }
    clear_corners(&mut dst, width, height, mask, r);
    dst
}

pub fn rgb_to_rgba(pix: &[u8], width: usize, height: usize, mask: &[u8], r: usize, out: Option<Vec<u8>>) -> Vec<u8> {
    let mut dst = match out {
        Some(o) if o.len() == width * height * 4 => o,
        _ => vec![0u8; width * height * 4],
    };
    for (px, o) in pix[..width * height * 3].as_chunks::<3>().0.iter().zip(dst.as_chunks_mut::<4>().0.iter_mut()) {
        o[..3].copy_from_slice(px);
        o[3] = 255;
    }
    clear_corners(&mut dst, width, height, mask, r);
    dst
}

pub fn turn(pix: &[u8], width: usize, height: usize, stride: usize, turns: usize, out: Option<Vec<u8>>) -> (Vec<u8>, usize, usize) {
    let turns = turns & 3;
    let mut dst = match out {
        Some(o) if o.len() == width * height * 4 => o,
        _ => vec![0u8; width * height * 4],
    };
    for y in 0..height {
        let row = &pix[y * stride..y * stride + width * 4];
        for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
            let k = match turns {
                1 => x * height + height - 1 - y,
                2 => (height - 1 - y) * width + width - 1 - x,
                3 => (width - 1 - x) * height + y,
                _ => y * width + x,
            };
            dst[k * 4..k * 4 + 4].copy_from_slice(px);
        }
    }
    if turns % 2 == 1 { (dst, height, width) } else { (dst, width, height) }
}

pub fn clear_corners(dst: &mut [u8], width: usize, height: usize, mask: &[u8], r: usize) {
    let mask_width = r;
    let r = r.min(width / 2).min(height / 2);
    for y in 0..r {
        for x in 0..r {
            let a = mask[y * mask_width + x];
            if a == 255 {
                continue;
            }
            for k in [y * width + x, y * width + width - 1 - x, (height - 1 - y) * width + x, (height - 1 - y) * width + width - 1 - x] {
                dst[k * 4 + 3] = a;
            }
        }
    }
}

pub fn in_canvas(img: &Image, width: usize, height: usize, left: i64, top: i64) -> Image {
    let n = (img.format / 8) as usize;
    let mut out = vec![0u8; width * height * n];
    let x0 = left.max(0);
    let x1 = (width as i64).min(left + img.width as i64);
    if x1 > x0 {
        for y in top.max(0)..(height as i64).min(top + img.height as i64) {
            let from = (((y - top) as usize * img.width) as i64 + (x0 - left)) as usize * n;
            let len = (x1 - x0) as usize * n;
            let to = (y as usize * width + x0 as usize) * n;
            out[to..to + len].copy_from_slice(&img.pix[from..from + len]);
        }
    }
    Image { pix: out, format: img.format, width, height }
}

/// Averages blocks so text doesn't alias as it moves.
pub fn thumbnail(pix: &[u8], width: usize, height: usize, format: u32, max_height: usize) -> Image {
    let n = (format / 8) as usize;
    let step = 1.max(height.div_ceil(max_height));
    let (w, h) = (width / step, height / step);
    let mut out = vec![0u8; w * h * n];
    let area = (step * step) as u32;
    for y in 0..h {
        for x in 0..w {
            for c in 0..n {
                let mut sum = 0u32;
                for dy in 0..step {
                    let row = ((y * step + dy) * width + x * step) * n + c;
                    for dx in 0..step {
                        sum += pix[row + dx * n] as u32;
                    }
                }
                out[(y * w + x) * n + c] = (sum / area) as u8;
            }
        }
    }
    Image { pix: out, format, width: w, height: h }
}

pub fn blur(img: Image, r: usize) -> Image {
    if r < 1 {
        return img;
    }
    let (w, h) = (img.width, img.height);
    let n = (img.format / 8) as usize;
    let div = (2 * r + 1) as i64;
    let pass = |src: &[u8], lines: usize, len: usize, step: usize, line_step: usize| {
        let mut out = vec![0u8; src.len()];
        let last = (len - 1) * step;
        for line in 0..lines {
            let base = line * line_step;
            for c in 0..n {
                let o = base + c;
                let mut sum = src[o] as i64 * (r as i64 + 1);
                for i in 1..=r {
                    sum += src[o + i.min(len - 1) * step] as i64;
                }
                for i in 0..len {
                    out[o + i * step] = (sum / div) as u8;
                    sum += src[o + last.min((i + r + 1) * step)] as i64 - src[o + i.saturating_sub(r) * step] as i64;
                }
            }
        }
        out
    };
    let across = pass(&img.pix, h, w, n, w * n);
    Image { pix: pass(&across, w, h, w * n, n), ..img }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radius_follows_the_short_side() {
        assert_eq!(corner_radius(100, 200, Platform::Ios), corner_radius(200, 100, Platform::Ios));
        assert!((corner_radius(1000, 1000, Platform::Android) - 35.0).abs() < 1e-9);
        assert!(corner_radius(402, 874, Platform::Ios) > corner_radius(820, 1180, Platform::Ios) * 0.9);
    }

    #[test]
    fn mask_is_covered_inside_and_clear_outside() {
        let m = corner_mask(10);
        assert_eq!(m[99], 255);
        assert_eq!(m[0], 0);
    }

    #[test]
    fn converts_bgra_to_rgba_with_stride() {
        let pix = [1u8, 2, 3, 0, 4, 5, 6, 0, 0, 0, 0, 0, 7, 8, 9, 0, 10, 11, 12, 0, 0, 0, 0, 0];
        let out = to_rgba(&pix, 2, 2, 12, &[], 0, None);
        assert_eq!(out, [3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255, 12, 11, 10, 255]);
    }

    #[test]
    fn corners_turn_transparent_and_keep_their_colour() {
        let pix = vec![200u8; 20 * 20 * 3];
        let mask = corner_mask(5);
        let out = rgb_to_rgba(&pix, 20, 20, &mask, 5, None);
        for k in [0, 19, 20 * 19, 20 * 20 - 1] {
            assert_eq!(out[k * 4 + 3], 0, "corner {k}");
            assert_eq!(out[k * 4], 200);
        }
        assert_eq!(out[(10 * 20 + 10) * 4 + 3], 255);
    }

    #[test]
    fn turns_a_quarter_clockwise() {
        let pix = [1u8, 1, 1, 1, 2, 2, 2, 2];
        let (out, w, h) = turn(&pix, 2, 1, 8, 1, None);
        assert_eq!((w, h), (1, 2));
        assert_eq!(out, [1, 1, 1, 1, 2, 2, 2, 2]);
        let (out, ..) = turn(&pix, 2, 1, 8, 2, None);
        assert_eq!(out, [2, 2, 2, 2, 1, 1, 1, 1]);
    }

    #[test]
    fn thumbnail_averages_blocks() {
        let pix = [0u8, 0, 0, 0, 100, 100, 100, 200, 0, 0, 0, 0, 100, 100, 100, 200];
        let t = thumbnail(&pix, 2, 2, 32, 1);
        assert_eq!((t.width, t.height), (1, 1));
        assert_eq!(&t.pix, &[50, 50, 50, 100]);
    }

    #[test]
    fn blur_keeps_flat_images_flat() {
        let img = Image { pix: vec![80; 5 * 5 * 3], format: 24, width: 5, height: 5 };
        assert!(blur(img, 2).pix.iter().all(|&v| v == 80));
    }

    #[test]
    fn canvas_places_and_fills() {
        let img = Image { pix: vec![9; 2 * 2 * 4], format: 32, width: 2, height: 2 };
        let c = in_canvas(&img, 4, 4, 1, 1);
        assert_eq!(&c.pix[0..4], &[0, 0, 0, 0]);
        assert_eq!(&c.pix[(4 + 1) * 4..(4 + 1) * 4 + 4], &[9, 9, 9, 9]);
    }
}
