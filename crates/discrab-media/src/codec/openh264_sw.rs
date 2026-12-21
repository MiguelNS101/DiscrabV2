//! Cross-platform software H.264 encoder & decoder powered by Cisco OpenH264 (zero external DLLs).

use crate::codec::{
    i420_to_rgba, rgba_to_i420, CodecBackendKind, VideoDecoder, VideoEncoder, VideoEncoderConfig,
};
use crate::types::{EncodedVideoFrame, RawVideoFrame};
use anyhow::{anyhow, Result};
use openh264::decoder::Decoder;
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, RateControlMode, UsageType,
};
use openh264::formats::{YUVSlices, YUVSource};
use openh264::{nal_units, OpenH264API};
use std::time::{Duration, Instant};

pub struct OpenH264Encoder {
    encoder: Encoder,
    config: VideoEncoderConfig,
    i420_scratch: Vec<u8>,
    frame_counter: u64,
    keyframe_pending: bool,
    last_rebuild: Instant,
    last_encoded_dims: (u32, u32),
}

impl OpenH264Encoder {
    pub fn new(config: VideoEncoderConfig) -> Result<Self> {
        let cfg = VideoEncoderConfig {
            width: (config.width & !1).max(16),
            height: (config.height & !1).max(16),
            fps: config.fps.clamp(10, 120),
            bitrate_bps: config.bitrate_bps.clamp(300_000, 25_000_000),
        };
        let encoder = build_encoder(cfg)?;
        Ok(Self {
            encoder,
            config: cfg,
            i420_scratch: Vec::new(),
            frame_counter: 0,
            keyframe_pending: true,
            last_rebuild: Instant::now(),
            last_encoded_dims: (0, 0),
        })
    }

    fn rebuild(&mut self) -> Result<()> {
        self.encoder = build_encoder(self.config)?;
        self.keyframe_pending = true;
        self.last_rebuild = Instant::now();
        Ok(())
    }
}

fn build_encoder(cfg: VideoEncoderConfig) -> Result<Encoder> {
    let api = OpenH264API::from_source();
    // Use CameraVideoRealTime + Complexity::Low + RateControlMode::Bitrate + skip_frames(true)
    // with 2 threads: ScreenContentRealTime + 4 threads + skip_frames(false) stalls Cisco OpenH264
    // at 1080p/1440p due to heavy block-hash search and multi-slice sync overhead.
    let enc_cfg = EncoderConfig::new()
        .bitrate(BitRate::from_bps(cfg.bitrate_bps))
        .max_frame_rate(FrameRate::from_hz(cfg.fps as f32))
        .usage_type(UsageType::CameraVideoRealTime)
        .rate_control_mode(RateControlMode::Bitrate)
        .complexity(Complexity::Low)
        .num_threads(2)
        .skip_frames(true);
    Encoder::with_api_config(api, enc_cfg)
        .map_err(|e| anyhow!("OpenH264 encoder init failed: {e:?}"))
}

impl VideoEncoder for OpenH264Encoder {
    fn backend_kind(&self) -> CodecBackendKind {
        CodecBackendKind::OpenH264Software
    }

    fn encode(&mut self, frame: &RawVideoFrame) -> Result<Option<EncodedVideoFrame>> {
        // Never upscale beyond native capture resolution (e.g. picking 1440p on a 1080p monitor)
        // — upscaling burns CPU and multiplies H.264 macroblocks without adding real detail.
        let src_w = (frame.width & !1).max(16);
        let src_h = (frame.height & !1).max(16);
        let target_w = (self.config.width.min(src_w) & !1).max(16);
        let target_h = (self.config.height.min(src_h) & !1).max(16);

        if self.last_encoded_dims != (0, 0) && self.last_encoded_dims != (target_w, target_h) {
            let _ = self.rebuild();
        }
        self.last_encoded_dims = (target_w, target_h);

        let scaled_frame;
        let prepared = if frame.width != target_w || frame.height != target_h {
            scaled_frame = frame.scale_to(target_w, target_h);
            &scaled_frame
        } else {
            frame
        };

        let w = prepared.width as usize;
        let h = prepared.height as usize;

        rgba_to_i420(&prepared.rgba, w, h, &mut self.i420_scratch);

        // Emit periodic IDR keyframes every 4 seconds or immediately on PLI request.
        let keyframe_interval = (self.config.fps as u64 * 4).max(60);
        if self.keyframe_pending || self.frame_counter % keyframe_interval == 0 {
            self.encoder.force_intra_frame();
            self.keyframe_pending = false;
        }
        self.frame_counter += 1;

        let y_len = w * h;
        let uv_len = (w / 2) * (h / 2);
        let yuv = YUVSlices::new(
            (
                &self.i420_scratch[..y_len],
                &self.i420_scratch[y_len..y_len + uv_len],
                &self.i420_scratch[y_len + uv_len..y_len + uv_len * 2],
            ),
            (w, h),
            (w, w / 2, w / 2),
        );

        let bitstream = self
            .encoder
            .encode(&yuv)
            .map_err(|e| anyhow!("OpenH264 encode error: {e:?}"))?;

        let frame_type = bitstream.frame_type();
        let data = bitstream.to_vec();
        if data.is_empty() {
            return Ok(None);
        }

        let is_keyframe = matches!(frame_type, FrameType::IDR | FrameType::I);
        let timestamp_90khz = ((frame.timestamp_us * 90) / 1000) as u32;

        Ok(Some(EncodedVideoFrame {
            width: prepared.width,
            height: prepared.height,
            is_keyframe,
            timestamp_90khz,
            data,
        }))
    }

    fn set_bitrate(&mut self, bitrate_bps: u32) {
        let clamped = bitrate_bps.clamp(300_000, 25_000_000);
        let diff = (clamped as i64 - self.config.bitrate_bps as i64).abs() as u64;
        let threshold = ((self.config.bitrate_bps as u64) * 35 / 100).max(1_500_000);
        if diff >= threshold && self.last_rebuild.elapsed() >= Duration::from_secs(12) {
            self.config.bitrate_bps = clamped;
            let _ = self.rebuild();
        }
    }

    fn force_keyframe(&mut self) {
        self.keyframe_pending = true;
    }
}

pub struct OpenH264Decoder {
    decoder: Decoder,
}

impl OpenH264Decoder {
    pub fn new() -> Result<Self> {
        let decoder =
            Decoder::new().map_err(|e| anyhow!("OpenH264 decoder init failed: {e:?}"))?;
        Ok(Self { decoder })
    }
}

impl VideoDecoder for OpenH264Decoder {
    fn backend_kind(&self) -> CodecBackendKind {
        CodecBackendKind::OpenH264Software
    }

    fn decode(&mut self, annex_b: &[u8], timestamp_us: u64) -> Result<Option<RawVideoFrame>> {
        let mut latest_frame: Option<RawVideoFrame> = None;

        for packet in nal_units(annex_b) {
            if let Ok(Some(yuv)) = self.decoder.decode(packet) {
                let (w, h) = yuv.dimensions();
                let (y_s, u_s, v_s) = yuv.strides();
                let rgba = i420_to_rgba(
                    yuv.y(),
                    yuv.u(),
                    yuv.v(),
                    y_s,
                    u_s,
                    v_s,
                    w,
                    h,
                );
                latest_frame = Some(RawVideoFrame::new(w as u32, h as u32, rgba, timestamp_us));
            }
        }

        Ok(latest_frame)
    }
}
