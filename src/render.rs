//! Blitting a [`Frame`] into the window's `softbuffer` surface.

use crate::frame::Frame;

/// How the picture is fitted into a window with a different aspect ratio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Keep the aspect ratio, adding black bars where needed.
    Contain,
    /// Fill the whole window, distorting the picture if necessary.
    Stretch,
}

impl Fit {
    pub fn toggled(self) -> Self {
        match self {
            Fit::Contain => Fit::Stretch,
            Fit::Stretch => Fit::Contain,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Fit::Contain => "contain",
            Fit::Stretch => "stretch",
        }
    }
}

/// Nearest-neighbour blit of `frame` into `dst` (`dst_w` x `dst_h` pixels).
///
/// This is a pure integer, cache-friendly loop: when the window matches the
/// camera resolution the whole picture is copied with a single `memcpy`, and
/// when only the vertical size differs each output row is a row copy.
pub fn blit(frame: &Frame, dst: &mut [u32], dst_w: usize, dst_h: usize, fit: Fit) {
    let fw = frame.width;
    let fh = frame.height;
    if fw == 0 || fh == 0 || dst.len() < dst_w * dst_h || dst_w == 0 || dst_h == 0 {
        return;
    }

    // Destination rectangle, computed with integer math to stay exact.
    let (dw, dh) = match fit {
        Fit::Stretch => (dst_w, dst_h),
        Fit::Contain => {
            if dst_w * fh <= dst_h * fw {
                // Width-limited: full width, height follows the aspect ratio.
                (dst_w, ((dst_w * fh + fw / 2) / fw).clamp(1, dst_h))
            } else {
                // Height-limited: full height, width follows the aspect ratio.
                (((dst_h * fw + fh / 2) / fh).clamp(1, dst_w), dst_h)
            }
        }
    };
    let x0 = (dst_w - dw) / 2;
    let y0 = (dst_h - dh) / 2;

    // Only clear the surface when the picture does not cover all of it (bars).
    if x0 != 0 || y0 != 0 || dw != dst_w || dh != dst_h {
        dst[..dst_w * dst_h].fill(0);
    }

    // 1:1 fast path: one contiguous copy for the whole frame.
    if x0 == 0 && y0 == 0 && dw == fw && dh == fh {
        dst[..fw * fh].copy_from_slice(&frame.pixels[..fw * fh]);
        return;
    }

    // Precompute the horizontal source column for every destination column.
    let xmap: Vec<usize> = (0..dw).map(|x| x * fw / dw).collect();
    let row_copy = dw == fw;
    for y in 0..dh {
        let sy = y * fh / dh;
        let src = &frame.pixels[sy * fw..sy * fw + fw];
        let start = (y0 + y) * dst_w + x0;
        let out = &mut dst[start..start + dw];
        if row_copy {
            out.copy_from_slice(src);
        } else {
            for (o, &sx) in out.iter_mut().zip(xmap.iter()) {
                *o = src[sx];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frame where pixel (x, y) has the unique value y * 100 + x.
    fn test_frame(w: usize, h: usize) -> Frame {
        let pixels = (0..w * h).map(|i| (i as u32) + 1).collect();
        Frame::new(1, w, h, pixels)
    }

    #[test]
    fn exact_copy_is_identity() {
        let frame = test_frame(4, 3);
        let mut dst = vec![0u32; 12];
        blit(&frame, &mut dst, 4, 3, Fit::Contain);
        assert_eq!(dst, frame.pixels);
        blit(&frame, &mut dst, 4, 3, Fit::Stretch);
        assert_eq!(dst, frame.pixels);
    }

    #[test]
    fn letterboxes_widescreen_into_square() {
        // 4x2 frame into 8x8 window: scale 2x, picture is 8x4, bars top/bottom.
        let frame = test_frame(4, 2);
        let mut dst = vec![0u32; 64];
        blit(&frame, &mut dst, 8, 8, Fit::Contain);
        // Rows 0..2 are black bars.
        assert!(dst[..16].iter().all(|&p| p == 0));
        assert!(dst[48..].iter().all(|&p| p == 0));
        // Rows 2..6 contain the 2x upscaled frame.
        for y in 0..4 {
            let sy = y / 2;
            for x in 0..8 {
                let sx = x / 2;
                assert_eq!(dst[(2 + y) * 8 + x], sy as u32 * 4 + sx as u32 + 1);
            }
        }
    }

    #[test]
    fn pillarboxes_tall_frame() {
        // 2x4 frame into 6x4 window: scale 1, picture 2x4 centered, bars left/right.
        let frame = test_frame(2, 4);
        let mut dst = vec![0u32; 24];
        blit(&frame, &mut dst, 6, 4, Fit::Contain);
        for y in 0..4 {
            assert_eq!(dst[y * 6], 0);
            assert_eq!(dst[y * 6 + 1], 0);
            assert_eq!(dst[y * 6 + 2], frame.pixels[y * 2]);
            assert_eq!(dst[y * 6 + 3], frame.pixels[y * 2 + 1]);
            assert_eq!(dst[y * 6 + 4], 0);
            assert_eq!(dst[y * 6 + 5], 0);
        }
    }

    #[test]
    fn stretch_fills_every_pixel() {
        let frame = test_frame(2, 1);
        let mut dst = vec![7u32; 5 * 3];
        blit(&frame, &mut dst, 5, 3, Fit::Stretch);
        // No pixel is left as the old fill value.
        assert!(dst
            .iter()
            .all(|&p| p == frame.pixels[0] || p == frame.pixels[1]));
        // Every row maps to the single source row.
        for y in 0..3 {
            for x in 0..5 {
                assert_eq!(dst[y * 5 + x], frame.pixels[x * 2 / 5]);
            }
        }
    }

    #[test]
    fn exact_width_vertical_scaling_uses_row_copies() {
        // 2x2 frame stretched to 2x4: width stays 1:1, rows are duplicated.
        let frame = test_frame(2, 2);
        let mut dst = vec![0u32; 8];
        blit(&frame, &mut dst, 2, 4, Fit::Stretch);
        assert_eq!(dst, vec![1, 2, 1, 2, 3, 4, 3, 4]);
    }

    #[test]
    fn degenerate_inputs_do_not_panic() {
        let frame = test_frame(2, 2);
        let mut dst = vec![0u32; 4];
        blit(&frame, &mut dst, 0, 4, Fit::Contain); // zero width
        blit(&frame, &mut dst, 4, 0, Fit::Stretch); // zero height
        let mut tiny = vec![0u32; 2];
        blit(&frame, &mut tiny, 4, 4, Fit::Contain); // dst too small
        assert_eq!(tiny, vec![0, 0]);
    }
}
