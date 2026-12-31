//! Conversion of raw camera buffers into packed `0x00RRGGBB` pixels.
//!
//! Every converter writes directly into a `Vec<u32>` in a single pass, with no
//! intermediate allocations. All loops are safe Rust and auto-vectorize well
//! in release builds.

use nokhwa::utils::FrameFormat;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::JpegDecoder;

use crate::frame::Frame;

/// Decode one raw camera buffer into a [`Frame`].
///
/// `width` and `height` come from the negotiated camera format. For MJPEG the
/// real picture size is taken from the JPEG headers instead, because some
/// cameras pad the compressed stream.
pub fn decode_frame(
    seq: u64,
    width: u32,
    height: u32,
    format: FrameFormat,
    data: &[u8],
) -> Result<Frame, String> {
    let w = width as usize;
    let h = height as usize;
    match format {
        FrameFormat::MJPEG => decode_mjpeg(seq, data),
        FrameFormat::YUYV => yuyv_to_frame(seq, w, h, data),
        FrameFormat::NV12 => nv12_to_frame(seq, w, h, data),
        FrameFormat::GRAY => gray_to_frame(seq, w, h, data),
        FrameFormat::RAWRGB => rgb_to_frame(seq, w, h, data, false),
        FrameFormat::RAWBGR => rgb_to_frame(seq, w, h, data, true),
    }
}

#[inline(always)]
fn pack(r: i32, g: i32, b: i32) -> u32 {
    ((r.clamp(0, 255) as u32) << 16) | ((g.clamp(0, 255) as u32) << 8) | (b.clamp(0, 255) as u32)
}

/// BT.601 limited-range YUV (as delivered by UVC cameras) to RGB.
/// `y` is in 16..=235, `d = U - 128` and `e = V - 128` are in -128..=127.
#[inline(always)]
fn yuv_pixel(y: i32, d: i32, e: i32) -> u32 {
    let c = 298 * (y - 16) + 128;
    pack(
        (c + 409 * e) >> 8,
        (c - 100 * d - 208 * e) >> 8,
        (c + 516 * d) >> 8,
    )
}

fn yuyv_to_frame(seq: u64, w: usize, h: usize, data: &[u8]) -> Result<Frame, String> {
    // YUYV is packed as [Y0 U Y1 V] macropixels, two pixels per four bytes.
    // Odd widths need one padding pixel per row, hence `div_ceil`.
    let pairs = w.div_ceil(2);
    let row_bytes = pairs * 4;
    let need = row_bytes * h;
    if data.len() < need {
        return Err(format!(
            "YUYV buffer too small: got {} bytes, need {need} for {w}x{h}",
            data.len()
        ));
    }
    let mut pixels = vec![0u32; w * h];
    for y in 0..h {
        let row = &data[y * row_bytes..y * row_bytes + row_bytes];
        let out = &mut pixels[y * w..(y + 1) * w];
        for (i, mac) in row.as_chunks::<4>().0.iter().enumerate() {
            let y0 = mac[0] as i32;
            let d = mac[1] as i32 - 128;
            let y1 = mac[2] as i32;
            let e = mac[3] as i32 - 128;
            let x = i * 2;
            out[x] = yuv_pixel(y0, d, e);
            if x + 1 < w {
                out[x + 1] = yuv_pixel(y1, d, e);
            }
        }
    }
    Ok(Frame::new(seq, w, h, pixels))
}

fn nv12_to_frame(seq: u64, w: usize, h: usize, data: &[u8]) -> Result<Frame, String> {
    // NV12: one full-size Y plane followed by a half-size, interleaved UV plane.
    let y_size = w * h;
    let uv_stride = w.div_ceil(2) * 2;
    let uv_rows = h.div_ceil(2);
    let need = y_size + uv_stride * uv_rows;
    if data.len() < need {
        return Err(format!(
            "NV12 buffer too small: got {} bytes, need {need} for {w}x{h}",
            data.len()
        ));
    }
    let mut pixels = vec![0u32; y_size];
    for y in 0..h {
        let y_row = &data[y * w..(y + 1) * w];
        let uv_row = &data[y_size + (y / 2) * uv_stride..y_size + (y / 2 + 1) * uv_stride];
        let out = &mut pixels[y * w..(y + 1) * w];
        for (x, o) in out.iter_mut().enumerate() {
            let d = uv_row[(x / 2) * 2] as i32 - 128;
            let e = uv_row[(x / 2) * 2 + 1] as i32 - 128;
            *o = yuv_pixel(y_row[x] as i32, d, e);
        }
    }
    Ok(Frame::new(seq, w, h, pixels))
}

fn gray_to_frame(seq: u64, w: usize, h: usize, data: &[u8]) -> Result<Frame, String> {
    let need = w * h;
    if data.len() < need {
        return Err(format!(
            "GRAY buffer too small: got {} bytes, need {need} for {w}x{h}",
            data.len()
        ));
    }
    let pixels = data[..need]
        .iter()
        .map(|&luma| u32::from(luma) * 0x0001_0101)
        .collect();
    Ok(Frame::new(seq, w, h, pixels))
}

fn rgb_to_frame(seq: u64, w: usize, h: usize, data: &[u8], bgr: bool) -> Result<Frame, String> {
    let need = w * h * 3;
    if data.len() < need {
        return Err(format!(
            "{} buffer too small: got {} bytes, need {need} for {w}x{h}",
            if bgr { "BGR" } else { "RGB" },
            data.len()
        ));
    }
    let pixels = data[..need]
        .as_chunks::<3>()
        .0
        .iter()
        .map(|px| {
            let (r, g, b) = if bgr {
                (px[2], px[1], px[0])
            } else {
                (px[0], px[1], px[2])
            };
            (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
        })
        .collect();
    Ok(Frame::new(seq, w, h, pixels))
}

fn decode_mjpeg(seq: u64, data: &[u8]) -> Result<Frame, String> {
    let mut decoder = JpegDecoder::new(ZCursor::new(data));
    let rgb = decoder
        .decode()
        .map_err(|e| format!("JPEG decode failed: {e}"))?;
    let info = decoder
        .info()
        .ok_or_else(|| "JPEG decode failed: no image info".to_string())?;
    let (w, h) = (usize::from(info.width), usize::from(info.height));
    let count = w * h;
    let pixels = match rgb.len() {
        // Colour JPEG, decoded to RGB24 by default.
        len if len == count * 3 => rgb
            .as_chunks::<3>()
            .0
            .iter()
            .map(|px| (u32::from(px[0]) << 16) | (u32::from(px[1]) << 8) | u32::from(px[2]))
            .collect(),
        // Grayscale JPEG.
        len if len == count => rgb
            .iter()
            .map(|&luma| u32::from(luma) * 0x0001_0101)
            .collect(),
        len => {
            return Err(format!(
                "unexpected JPEG output size {len} for {w}x{h} (unsupported JPEG colorspace)"
            ));
        }
    };
    Ok(Frame::new(seq, w, h, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLACK: u32 = 0x000000;
    const WHITE: u32 = 0xFFFFFF;

    #[test]
    fn yuyv_black_white() {
        // Two macropixels: (black, white) then (white, black).
        let data = [
            16, 128, 235, 128, // Y0=black, Y1=white, U=V=128
            235, 128, 16, 128, // Y0=white, Y1=black
        ];
        let f = yuyv_to_frame(1, 4, 1, &data).unwrap();
        assert_eq!(f.pixels, vec![BLACK, WHITE, WHITE, BLACK]);
    }

    #[test]
    fn yuyv_primaries() {
        // Pure red-ish macropixel (BT.601: Y=82, U=90, V=240).
        let f = yuyv_to_frame(1, 2, 1, &[82, 90, 82, 240]).unwrap();
        let p = f.pixels[0];
        let (r, g, b) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
        assert!(r > 200, "r={r}");
        assert!(g < 40, "g={g}");
        assert!(b < 40, "b={b}");
        assert_eq!(f.pixels[1], p, "both pixels share the same chroma");
    }

    #[test]
    fn yuyv_odd_width() {
        // Odd width: one macropixel per row, the padding pixel is ignored.
        let data = [16, 128, 16, 128, 235, 128, 235, 128];
        let f = yuyv_to_frame(1, 1, 2, &data).unwrap();
        assert_eq!(f.pixels, vec![BLACK, WHITE]);
    }

    #[test]
    fn yuyv_too_small() {
        assert!(yuyv_to_frame(1, 4, 4, &[0; 8]).is_err());
    }

    #[test]
    fn nv12_black_white() {
        // 2x2: Y = [black, white; black, white], UV = neutral.
        let data = [16, 235, 16, 235, 128, 128];
        let f = nv12_to_frame(1, 2, 2, &data).unwrap();
        assert_eq!(f.pixels, vec![BLACK, WHITE, BLACK, WHITE]);
    }

    #[test]
    fn nv12_too_small() {
        assert!(nv12_to_frame(1, 2, 2, &[0; 5]).is_err());
    }

    #[test]
    fn gray_scales() {
        let f = gray_to_frame(1, 3, 1, &[0, 128, 255]).unwrap();
        assert_eq!(f.pixels, vec![0x000000, 0x808080, 0xFFFFFF]);
        assert!(gray_to_frame(1, 3, 1, &[0, 1]).is_err());
    }

    #[test]
    fn rgb_and_bgr() {
        let rgb = [255, 0, 0, 0, 255, 0, 0, 0, 255];
        let f = rgb_to_frame(1, 3, 1, &rgb, false).unwrap();
        assert_eq!(f.pixels, vec![0xFF0000, 0x00FF00, 0x0000FF]);
        let bgr = [0, 0, 255, 0, 255, 0, 255, 0, 0];
        let f = rgb_to_frame(1, 3, 1, &bgr, true).unwrap();
        assert_eq!(f.pixels, vec![0xFF0000, 0x00FF00, 0x0000FF]);
        assert!(rgb_to_frame(1, 3, 1, &rgb[..8], false).is_err());
    }

    #[test]
    fn dispatches_by_format() {
        let f = decode_frame(7, 2, 1, FrameFormat::GRAY, &[0, 255]).unwrap();
        assert_eq!(f.seq, 7);
        assert_eq!((f.width, f.height), (2, 1));
        assert_eq!(f.pixels, vec![0x000000, 0xFFFFFF]);
    }
}
