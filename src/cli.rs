use clap::Parser;
use nokhwa::utils::FrameFormat;

/// Live webcam preview straight to your screen.
///
/// All resolutions, frame rates and pixel formats reported by the camera are
/// supported. With no options, wcamera picks the best mode (largest
/// resolution, then highest frame rate) and opens a window sized to the video.
#[derive(Parser, Debug, Clone)]
#[command(name = "wcamera", version, about, long_about = None)]
pub struct Cli {
    /// Camera index or device path (e.g. 0, 1 or /dev/video0)
    #[arg(short, long, default_value = "0")]
    pub device: String,

    /// Capture resolution WxH (e.g. 1280x720)
    #[arg(short, long, value_parser = parse_resolution, value_name = "WxH")]
    pub resolution: Option<(u32, u32)>,

    /// Capture frame rate in frames per second (e.g. 30 or 60)
    #[arg(long, value_parser = parse_fps)]
    pub fps: Option<u32>,

    /// Capture pixel format: MJPEG, YUYV, NV12, GRAY, RAWRGB, RAWBGR
    #[arg(short, long, value_parser = parse_format)]
    pub format: Option<FrameFormat>,

    /// List available cameras and exit
    #[arg(short, long)]
    pub list: bool,

    /// List all modes supported by the selected camera and exit
    #[arg(long)]
    pub list_modes: bool,

    /// Start in fullscreen
    #[arg(long)]
    pub fullscreen: bool,

    /// Stretch the picture to the window instead of preserving aspect ratio
    #[arg(long)]
    pub stretch: bool,

    /// Print live capture/display statistics to stdout
    #[arg(long)]
    pub stats: bool,

    /// Number of parallel frame-decoder threads (auto by default)
    #[arg(
        short = 't',
        long,
        value_parser = clap::value_parser!(u8).range(1..=16),
        default_value_t = default_threads(),
    )]
    pub threads: u8,
}

/// Sensible default for `--threads`: leave one core for the UI and the system,
/// and cap the pool so small cameras do not spawn an unreasonable number of
/// mostly idle threads on big machines.
pub fn default_threads() -> u8 {
    std::thread::available_parallelism()
        .map(|n| n.get().saturating_sub(1).clamp(1, 4) as u8)
        .unwrap_or(1)
}

fn parse_resolution(s: &str) -> Result<(u32, u32), String> {
    let (w, h) = s
        .split_once(['x', 'X', '×'])
        .ok_or_else(|| format!("invalid resolution '{s}', expected WxH (e.g. 1280x720)"))?;
    let w: u32 = w
        .trim()
        .parse()
        .map_err(|_| format!("invalid width '{w}' in resolution '{s}'"))?;
    let h: u32 = h
        .trim()
        .parse()
        .map_err(|_| format!("invalid height '{h}' in resolution '{s}'"))?;
    if w == 0 || h == 0 {
        return Err(format!("resolution '{s}' must be non-zero"));
    }
    Ok((w, h))
}

fn parse_fps(s: &str) -> Result<u32, String> {
    let fps: u32 = s
        .trim()
        .parse()
        .map_err(|_| format!("invalid frame rate '{s}', expected a positive integer"))?;
    if fps == 0 {
        return Err("frame rate must be greater than zero".to_string());
    }
    Ok(fps)
}

fn parse_format(s: &str) -> Result<FrameFormat, String> {
    match s.trim().to_ascii_uppercase().as_str() {
        "MJPEG" | "MJPG" => Ok(FrameFormat::MJPEG),
        "YUYV" | "YUY2" => Ok(FrameFormat::YUYV),
        "NV12" => Ok(FrameFormat::NV12),
        "GRAY" | "GREY" => Ok(FrameFormat::GRAY),
        "RAWRGB" | "RGB" | "RGB3" => Ok(FrameFormat::RAWRGB),
        "RAWBGR" | "BGR" | "BGR3" => Ok(FrameFormat::RAWBGR),
        other => Err(format!(
            "unsupported pixel format '{other}', expected one of: MJPEG, YUYV, NV12, GRAY, RAWRGB, RAWBGR"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_resolution() {
        assert_eq!(parse_resolution("1280x720").unwrap(), (1280, 720));
        assert_eq!(parse_resolution("1920X1080").unwrap(), (1920, 1080));
        assert!(parse_resolution("1280").is_err());
        assert!(parse_resolution("0x720").is_err());
        assert!(parse_resolution("axb").is_err());
    }

    #[test]
    fn parses_fps() {
        assert_eq!(parse_fps("60").unwrap(), 60);
        assert!(parse_fps("0").is_err());
        assert!(parse_fps("-1").is_err());
        assert!(parse_fps("abc").is_err());
    }

    #[test]
    fn parses_format() {
        assert_eq!(parse_format("mjpg").unwrap(), FrameFormat::MJPEG);
        assert_eq!(parse_format("MJPEG").unwrap(), FrameFormat::MJPEG);
        assert_eq!(parse_format("yuy2").unwrap(), FrameFormat::YUYV);
        assert_eq!(parse_format("rgb").unwrap(), FrameFormat::RAWRGB);
        assert!(parse_format("RGB565").is_err());
    }
}
