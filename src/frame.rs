/// A decoded video frame ready to be blitted to the screen.
///
/// Pixels are stored as packed `0x00RRGGBB` values, which is exactly the
/// format `softbuffer` expects, so rendering needs no further per-pixel work.
#[derive(Debug, Clone)]
pub struct Frame {
    /// Monotonically increasing frame number, used to detect fresh frames.
    pub seq: u64,
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

impl Frame {
    pub fn new(seq: u64, width: usize, height: usize, pixels: Vec<u32>) -> Self {
        debug_assert_eq!(pixels.len(), width * height);
        Self {
            seq,
            width,
            height,
            pixels,
        }
    }
}
