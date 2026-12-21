//! DisCrab V2 media pipeline:
//! - Screen & Window capture (`windows-capture` WGC on Windows, trait-ready for Linux).
//! - Multi-source Webcam & USB HDMI capture cards (`nokhwa` / Media Foundation).
//! - Hardware H.264 encode/decode via Windows Media Foundation MFT + `openh264` software fallback.
//! - Full-duplex Audio engine: WASAPI Process Loopback + `cpal` mic/capture-card + Opus/ADPCM + 14-bar visualizer + presence chimes.

pub mod audio_engine;
pub mod camera_capture;
pub mod codec;
pub mod screen_capture;
pub mod types;

pub use audio_engine::{
    AudioCodec, AudioCodecKind, AudioEngine, AudioInputDescriptor, EncodedAudioPacket,
    ImaAdpcmStereoCodec, PresenceSoundKind,
};
pub use camera_capture::{CameraCaptureManager, CameraDescriptor};
pub use codec::{
    create_best_decoder, create_best_encoder, i420_to_rgba, rgba_to_i420, CodecBackendKind,
    VideoDecoder, VideoEncoder,
};
pub use screen_capture::{
    create_screen_capture_backend, CaptureTarget, DisplayDescriptor, ScreenCaptureBackend,
    ScreenCaptureConfig, ScreenCaptureSession,
};
pub use types::{EncodedVideoFrame, RawVideoFrame};
