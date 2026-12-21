//! Shared media frame and device descriptor types.

use std::sync::Arc;

/// Uncompressed RGBA8 video frame ready for GPU texture upload or video encoding.
#[derive(Debug, Clone)]
pub struct RawVideoFrame {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8 pixel data (`width * height * 4` bytes).
    pub rgba: Arc<Vec<u8>>,
    /// Monotonic capture timestamp in microseconds.
    pub timestamp_us: u64,
}

impl RawVideoFrame {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>, timestamp_us: u64) -> Self {
        Self {
            width,
            height,
            rgba: Arc::new(rgba),
            timestamp_us,
        }
    }

    /// Fast RGBA8 rescaler using a precomputed horizontal offset lookup table (zero per-pixel division).
    pub fn scale_to(&self, target_w: u32, target_h: u32) -> Self {
        let tw = (target_w & !1).max(2);
        let th = (target_h & !1).max(2);
        if self.width == tw && self.height == th {
            return self.clone();
        }
        let src = self.rgba.as_slice();
        let sw = self.width as usize;
        let sh = self.height as usize;
        let dw = tw as usize;
        let dh = th as usize;
        let mut out = vec![0u8; dw * dh * 4];
        if sw == 0 || sh == 0 || src.len() < sw * sh * 4 {
            return Self {
                width: tw,
                height: th,
                rgba: Arc::new(out),
                timestamp_us: self.timestamp_us,
            };
        }

        let x_lut: Vec<usize> = (0..dw).map(|dx| ((dx * sw) / dw) * 4).collect();
        let src_stride = sw * 4;
        let dst_stride = dw * 4;

        for (dy, dst_row) in out.chunks_exact_mut(dst_stride).enumerate() {
            let sy = (dy * sh) / dh;
            let src_row = &src[sy * src_stride..(sy + 1) * src_stride];
            for (dst_px, &sx_off) in dst_row.chunks_exact_mut(4).zip(x_lut.iter()) {
                dst_px.copy_from_slice(&src_row[sx_off..sx_off + 4]);
            }
        }

        Self {
            width: tw,
            height: th,
            rgba: Arc::new(out),
            timestamp_us: self.timestamp_us,
        }
    }
}

/// Encoded H.264 Annex-B video access unit ready for QUIC datagram fragmentation.
#[derive(Debug, Clone)]
pub struct EncodedVideoFrame {
    pub width: u32,
    pub height: u32,
    pub is_keyframe: bool,
    pub timestamp_90khz: u32,
    pub data: Vec<u8>,
}
