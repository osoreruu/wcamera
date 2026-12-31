//! Camera mode list handling: sorting, labels and picking the best mode.

use nokhwa::utils::{CameraFormat, FrameFormat};

/// Order used when listing and cycling modes: compressed first, then raw.
fn format_order(format: FrameFormat) -> u8 {
    match format {
        FrameFormat::MJPEG => 0,
        FrameFormat::YUYV => 1,
        FrameFormat::NV12 => 2,
        FrameFormat::RAWRGB => 3,
        FrameFormat::RAWBGR => 4,
        FrameFormat::GRAY => 5,
    }
}

/// Tie-breaker when several formats offer the same resolution and frame rate.
/// Uncompressed formats win because they need no JPEG decoding.
fn format_preference(format: FrameFormat) -> u8 {
    match format {
        FrameFormat::YUYV => 5,
        FrameFormat::NV12 => 4,
        FrameFormat::RAWRGB => 3,
        FrameFormat::RAWBGR => 3,
        FrameFormat::MJPEG => 2,
        FrameFormat::GRAY => 1,
    }
}

/// Sort modes into a stable, human-friendly order and drop duplicates.
pub fn normalize_modes(modes: &mut Vec<CameraFormat>) {
    modes.sort_by_key(|m| {
        (
            format_order(m.format()),
            m.width(),
            m.height(),
            m.frame_rate(),
        )
    });
    modes.dedup();
}

/// Human-readable description, e.g. `1280x720 MJPEG @ 30 fps`.
pub fn mode_label(mode: &CameraFormat) -> String {
    format!(
        "{}x{} {} @ {} fps",
        mode.width(),
        mode.height(),
        mode.format(),
        mode.frame_rate()
    )
}

/// Pick the best mode matching the optional filters.
///
/// Among all matching modes the one with the most pixels wins, then the
/// highest frame rate, then the preferable pixel format. With no filters at
/// all this returns the camera's largest resolution at its highest frame rate.
pub fn choose_mode(
    modes: &[CameraFormat],
    resolution: Option<(u32, u32)>,
    fps: Option<u32>,
    format: Option<FrameFormat>,
) -> Result<usize, String> {
    let mut best: Option<(usize, (u64, u32, u8))> = None;
    for (i, m) in modes.iter().enumerate() {
        if let Some((w, h)) = resolution {
            if m.width() != w || m.height() != h {
                continue;
            }
        }
        if let Some(fps) = fps {
            if m.frame_rate() != fps {
                continue;
            }
        }
        if let Some(format) = format {
            if m.format() != format {
                continue;
            }
        }
        let key = (
            u64::from(m.width()) * u64::from(m.height()),
            m.frame_rate(),
            format_preference(m.format()),
        );
        if best.is_none_or(|(_, best_key)| key > best_key) {
            best = Some((i, key));
        }
    }
    best.map(|(i, _)| i)
        .ok_or_else(|| no_match_message(modes, resolution, fps, format))
}

/// Explain why nothing matched and what the camera offers instead.
fn no_match_message(
    modes: &[CameraFormat],
    resolution: Option<(u32, u32)>,
    fps: Option<u32>,
    format: Option<FrameFormat>,
) -> String {
    let mut requested = Vec::new();
    if let Some((w, h)) = resolution {
        requested.push(format!("{w}x{h}"));
    }
    if let Some(fps) = fps {
        requested.push(format!("{fps} fps"));
    }
    if let Some(format) = format {
        requested.push(format!("{format}"));
    }
    let mut msg = format!(
        "no camera mode matches {}",
        if requested.is_empty() {
            "the given filters".to_string()
        } else {
            requested.join(" ")
        }
    );

    // If only the frame rate is off, list the rates the camera does offer for
    // the requested resolution and format.
    if let Some(fps) = fps {
        let mut rates: Vec<u32> = modes
            .iter()
            .filter(|m| resolution.is_none_or(|(w, h)| m.width() == w && m.height() == h))
            .filter(|m| format.is_none_or(|f| m.format() == f))
            .map(CameraFormat::frame_rate)
            .collect();
        rates.sort_unstable();
        rates.dedup();
        if !rates.is_empty() {
            let rates: Vec<String> = rates.iter().map(|r| format!("{r} fps")).collect();
            msg.push_str(&format!(
                " (requested {fps} fps; available at this resolution/format: {})",
                rates.join(", ")
            ));
            return msg;
        }
    }

    let mut resolutions: Vec<String> = modes
        .iter()
        .filter(|m| format.is_none_or(|f| m.format() == f))
        .map(|m| format!("{}x{}", m.width(), m.height()))
        .collect();
    resolutions.sort();
    resolutions.dedup();
    if !resolutions.is_empty() {
        msg.push_str(&format!(
            ". Available resolutions: {}",
            resolutions.join(", ")
        ));
    }
    msg.push_str(". Run with --list-modes to see every mode.");
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(w: u32, h: u32, format: FrameFormat, fps: u32) -> CameraFormat {
        CameraFormat::new_from(w, h, format, fps)
    }

    fn sample() -> Vec<CameraFormat> {
        let mut modes = vec![
            mode(640, 480, FrameFormat::YUYV, 30),
            mode(1280, 720, FrameFormat::YUYV, 10),
            mode(1280, 720, FrameFormat::MJPEG, 30),
            mode(1280, 720, FrameFormat::MJPEG, 15),
            mode(640, 480, FrameFormat::MJPEG, 30),
            mode(640, 480, FrameFormat::MJPEG, 30), // duplicate on purpose
        ];
        normalize_modes(&mut modes);
        modes
    }

    #[test]
    fn sorts_and_dedups() {
        let modes = sample();
        assert_eq!(modes.len(), 5);
        assert_eq!(mode_label(&modes[0]), "640x480 MJPEG @ 30 fps");
        assert_eq!(mode_label(&modes[1]), "1280x720 MJPEG @ 15 fps");
        assert_eq!(mode_label(&modes[2]), "1280x720 MJPEG @ 30 fps");
        assert_eq!(mode_label(&modes[3]), "640x480 YUYV @ 30 fps");
        assert_eq!(mode_label(&modes[4]), "1280x720 YUYV @ 10 fps");
    }

    #[test]
    fn default_picks_largest_then_fastest() {
        let modes = sample();
        let i = choose_mode(&modes, None, None, None).unwrap();
        assert_eq!(mode_label(&modes[i]), "1280x720 MJPEG @ 30 fps");
    }

    #[test]
    fn filters_by_resolution_fps_and_format() {
        let modes = sample();
        // Without a format filter the uncompressed mode wins the tie.
        let i = choose_mode(&modes, Some((640, 480)), None, None).unwrap();
        assert_eq!(mode_label(&modes[i]), "640x480 YUYV @ 30 fps");

        let i = choose_mode(&modes, Some((640, 480)), None, Some(FrameFormat::MJPEG)).unwrap();
        assert_eq!(mode_label(&modes[i]), "640x480 MJPEG @ 30 fps");

        let i = choose_mode(&modes, Some((1280, 720)), Some(10), None).unwrap();
        assert_eq!(mode_label(&modes[i]), "1280x720 YUYV @ 10 fps");

        let i = choose_mode(&modes, None, Some(15), Some(FrameFormat::MJPEG)).unwrap();
        assert_eq!(mode_label(&modes[i]), "1280x720 MJPEG @ 15 fps");
    }

    #[test]
    fn prefers_uncompressed_on_ties() {
        let modes = vec![
            mode(640, 480, FrameFormat::MJPEG, 30),
            mode(640, 480, FrameFormat::YUYV, 30),
        ];
        let i = choose_mode(&modes, None, None, None).unwrap();
        assert_eq!(modes[i].format(), FrameFormat::YUYV);
    }

    #[test]
    fn reports_available_framerates() {
        let modes = sample();
        let err = choose_mode(&modes, Some((1280, 720)), Some(60), None).unwrap_err();
        assert!(err.contains("60 fps"), "{err}");
        assert!(err.contains("10 fps"), "{err}");
        assert!(err.contains("15 fps"), "{err}");
        assert!(err.contains("30 fps"), "{err}");
    }

    #[test]
    fn reports_available_resolutions() {
        let modes = sample();
        let err = choose_mode(&modes, Some((1920, 1080)), None, None).unwrap_err();
        assert!(err.contains("1920x1080"), "{err}");
        assert!(err.contains("640x480"), "{err}");
        assert!(err.contains("1280x720"), "{err}");
        assert!(err.contains("--list-modes"), "{err}");
    }
}
