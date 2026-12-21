//! Full-duplex Audio Engine for DisCrab V2:
//! - Capture: consumes WASAPI Process Loopback (`discrab-platform`) and/or `cpal` input devices
//!   (microphones, HDMI USB capture card audio).
//! - Compression: optional `audiopus` (Opus 48kHz stereo 160kbps CBR via `--features opus`) with
//!   a built-in pure-Rust 48kHz stereo IMA-ADPCM 4:1 fallback (zero CMake/C toolchain required).
//! - Playback: `cpal` output stream mixing multiple remote streams with per-stream volume, mute,
//!   jitter buffering, soft limiting, live 14-bar RMS spectrum levels, and presence chimes.

use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use discrab_core::types::StreamId;
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use tracing::{info, warn};

pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: usize = 2;
/// 20 ms frame at 48 kHz stereo = 960 stereo frames = 1920 interleaved i16 samples.
pub const AUDIO_FRAME_SAMPLES_PER_CH: usize = 960;
pub const AUDIO_FRAME_INTERLEAVED: usize = AUDIO_FRAME_SAMPLES_PER_CH * AUDIO_CHANNELS;

pub const AUDIO_FLAG_OPUS: u8 = 0b0000_0010;
pub const AUDIO_FLAG_ADPCM: u8 = 0b0000_0100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodecKind {
    Opus160k,
    ImaAdpcmStereo,
}

#[derive(Debug, Clone)]
pub struct AudioInputDescriptor {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub struct EncodedAudioPacket {
    pub codec_flag: u8,
    pub timestamp_90khz: u32,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceSoundKind {
    Join,
    Leave,
    ChatPing,
}

/// Audio frame codec trait (48 kHz stereo interleaved i16 PCM <-> compressed packet).
pub trait AudioCodec: Send {
    fn kind(&self) -> AudioCodecKind;
    fn codec_flag(&self) -> u8;
    fn encode_frame(&mut self, pcm_i16_stereo: &[i16]) -> Result<Vec<u8>>;
    fn decode_frame(&mut self, data: &[u8]) -> Result<Vec<i16>>;
}

pub fn create_default_audio_codec() -> Box<dyn AudioCodec> {
    #[cfg(feature = "opus")]
    {
        if let Ok(opus) = opus_impl::OpusAudioCodec::new() {
            info!("DisCrab V2 audio codec initialized: Opus 48kHz Stereo 160kbps");
            return Box::new(opus);
        }
    }
    Box::new(ImaAdpcmStereoCodec::default())
}

// ---------------------------------------------------------------------------
// Pure-Rust Stereo IMA-ADPCM 4:1 Codec (48 kHz stereo, zero native C build deps)
// ---------------------------------------------------------------------------

const IMA_INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];
const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

#[derive(Debug, Default, Clone, Copy)]
struct ImaChannelState {
    predictor: i32,
    step_index: usize,
}

impl ImaChannelState {
    fn encode_sample(&mut self, sample: i16) -> u8 {
        let step = IMA_STEP_TABLE[self.step_index];
        let mut diff = sample as i32 - self.predictor;
        let mut nibble = 0u8;
        if diff < 0 {
            nibble = 8;
            diff = -diff;
        }
        let mut vpdiff = step >> 3;
        if diff >= step {
            nibble |= 4;
            diff -= step;
            vpdiff += step;
        }
        if diff >= (step >> 1) {
            nibble |= 2;
            diff -= step >> 1;
            vpdiff += step >> 1;
        }
        if diff >= (step >> 2) {
            nibble |= 1;
            vpdiff += step >> 2;
        }
        if (nibble & 8) != 0 {
            self.predictor -= vpdiff;
        } else {
            self.predictor += vpdiff;
        }
        self.predictor = self.predictor.clamp(-32768, 32767);
        self.step_index =
            (self.step_index as i32 + IMA_INDEX_TABLE[nibble as usize]).clamp(0, 88) as usize;
        nibble
    }

    fn decode_nibble(&mut self, nibble: u8) -> i16 {
        let step = IMA_STEP_TABLE[self.step_index];
        let mut vpdiff = step >> 3;
        if (nibble & 4) != 0 {
            vpdiff += step;
        }
        if (nibble & 2) != 0 {
            vpdiff += step >> 1;
        }
        if (nibble & 1) != 0 {
            vpdiff += step >> 2;
        }
        if (nibble & 8) != 0 {
            self.predictor -= vpdiff;
        } else {
            self.predictor += vpdiff;
        }
        self.predictor = self.predictor.clamp(-32768, 32767);
        self.step_index =
            (self.step_index as i32 + IMA_INDEX_TABLE[(nibble & 0x0F) as usize]).clamp(0, 88)
                as usize;
        self.predictor as i16
    }
}

/// Packet-independent stereo IMA-ADPCM codec (packet loss never desynchronizes future packets).
#[derive(Debug, Default)]
pub struct ImaAdpcmStereoCodec;

impl AudioCodec for ImaAdpcmStereoCodec {
    fn kind(&self) -> AudioCodecKind {
        AudioCodecKind::ImaAdpcmStereo
    }

    fn codec_flag(&self) -> u8 {
        AUDIO_FLAG_ADPCM
    }

    fn encode_frame(&mut self, pcm_i16_stereo: &[i16]) -> Result<Vec<u8>> {
        if pcm_i16_stereo.len() < 2 {
            return Ok(Vec::new());
        }
        let frames = pcm_i16_stereo.len() / 2;
        let mut left = ImaChannelState {
            predictor: pcm_i16_stereo[0] as i32,
            step_index: 0,
        };
        let mut right = ImaChannelState {
            predictor: pcm_i16_stereo[1] as i32,
            step_index: 0,
        };

        // 8-byte header: L predictor (i16), L step_idx (u8), reserved (u8), R predictor (i16), R step_idx (u8), reserved (u8)
        let mut out = Vec::with_capacity(8 + frames);
        out.extend_from_slice(&(left.predictor as i16).to_le_bytes());
        out.push(left.step_index as u8);
        out.push(0);
        out.extend_from_slice(&(right.predictor as i16).to_le_bytes());
        out.push(right.step_index as u8);
        out.push(0);

        for i in 1..frames {
            let nl = left.encode_sample(pcm_i16_stereo[i * 2]);
            let nr = right.encode_sample(pcm_i16_stereo[i * 2 + 1]);
            out.push((nl & 0x0F) | ((nr & 0x0F) << 4));
        }
        Ok(out)
    }

    fn decode_frame(&mut self, data: &[u8]) -> Result<Vec<i16>> {
        if data.len() < 8 {
            return Err(anyhow!("IMA-ADPCM packet too small"));
        }
        let mut left = ImaChannelState {
            predictor: i16::from_le_bytes([data[0], data[1]]) as i32,
            step_index: (data[2] as usize).min(88),
        };
        let mut right = ImaChannelState {
            predictor: i16::from_le_bytes([data[4], data[5]]) as i32,
            step_index: (data[6] as usize).min(88),
        };

        let body = &data[8..];
        let mut pcm = Vec::with_capacity((body.len() + 1) * 2);
        pcm.push(left.predictor as i16);
        pcm.push(right.predictor as i16);

        for &byte in body {
            let nl = byte & 0x0F;
            let nr = (byte >> 4) & 0x0F;
            pcm.push(left.decode_nibble(nl));
            pcm.push(right.decode_nibble(nr));
        }
        Ok(pcm)
    }
}

#[cfg(feature = "opus")]
mod opus_impl {
    use super::*;
    use audiopus::coder::{Decoder, Encoder};
    use audiopus::{Application, Bitrate, Channels, SampleRate};

    pub struct OpusAudioCodec {
        encoder: Encoder,
        decoder: Decoder,
    }

    impl OpusAudioCodec {
        pub fn new() -> Result<Self> {
            let mut encoder =
                Encoder::new(SampleRate::Hz48000, Channels::Stereo, Application::Audio)
                    .map_err(|e| anyhow!("Opus encoder init failed: {e:?}"))?;
            let _ = encoder.set_bitrate(Bitrate::BitsPerSecond(160_000));
            let decoder = Decoder::new(SampleRate::Hz48000, Channels::Stereo)
                .map_err(|e| anyhow!("Opus decoder init failed: {e:?}"))?;
            Ok(Self { encoder, decoder })
        }
    }

    impl AudioCodec for OpusAudioCodec {
        fn kind(&self) -> AudioCodecKind {
            AudioCodecKind::Opus160k
        }

        fn codec_flag(&self) -> u8 {
            AUDIO_FLAG_OPUS
        }

        fn encode_frame(&mut self, pcm_i16_stereo: &[i16]) -> Result<Vec<u8>> {
            let mut out = vec![0u8; 4000];
            let len = self
                .encoder
                .encode(pcm_i16_stereo, &mut out)
                .map_err(|e| anyhow!("Opus encode error: {e:?}"))?;
            out.truncate(len);
            Ok(out)
        }

        fn decode_frame(&mut self, data: &[u8]) -> Result<Vec<i16>> {
            let mut out = vec![0i16; AUDIO_FRAME_INTERLEAVED * 2];
            let samples_per_ch = self
                .decoder
                .decode(Some(data), &mut out, false)
                .map_err(|e| anyhow!("Opus decode error: {e:?}"))?;
            out.truncate(samples_per_ch * AUDIO_CHANNELS);
            Ok(out)
        }
    }
}

// ---------------------------------------------------------------------------
// Stateful Zero-Drift Stereo Linear Resampler
// ---------------------------------------------------------------------------

/// Continuous fractional-phase stereo resampler that preserves exact sample ratios across
/// arbitrary chunk boundaries (zero sample-drop drift when converting 44.1 kHz <-> 48 kHz).
#[derive(Debug, Default, Clone)]
pub struct StereoF32Resampler {
    phase: f64,
    prev_l: f32,
    prev_r: f32,
    has_prev: bool,
}

impl StereoF32Resampler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn process_pairs(
        &mut self,
        input: &[(f32, f32)],
        src_rate: u32,
        dst_rate: u32,
    ) -> Vec<(f32, f32)> {
        if input.is_empty() {
            return Vec::new();
        }
        if src_rate == dst_rate || src_rate == 0 || dst_rate == 0 {
            self.phase = 0.0;
            self.has_prev = false;
            return input.to_vec();
        }
        let src_frames = input.len();
        if src_frames == 1 && !self.has_prev {
            self.prev_l = input[0].0;
            self.prev_r = input[0].1;
            self.has_prev = true;
            self.phase = 0.0;
            return vec![input[0]];
        }

        let step = src_rate as f64 / dst_rate as f64;
        let offset = usize::from(self.has_prev);
        let total_frames = src_frames + offset;
        let est = ((src_frames as f64 / step).ceil() as usize).saturating_add(2);
        let mut out = Vec::with_capacity(est);

        let sample_at = |idx: usize| -> (f32, f32) {
            if self.has_prev && idx == 0 {
                (self.prev_l, self.prev_r)
            } else {
                input[(idx - offset).min(src_frames - 1)]
            }
        };

        while self.phase + 1.0 < total_frames as f64 {
            let idx = self.phase as usize;
            let frac = (self.phase - idx as f64) as f32;
            let (l0, r0) = sample_at(idx);
            let (l1, r1) = sample_at(idx + 1);
            out.push((l0 + (l1 - l0) * frac, r0 + (r1 - r0) * frac));
            self.phase += step;
        }

        let last = input[src_frames - 1];
        self.prev_l = last.0;
        self.prev_r = last.1;
        if self.has_prev {
            self.phase = (self.phase - src_frames as f64).max(0.0);
        } else {
            self.phase = (self.phase - (src_frames - 1) as f64).max(0.0);
            self.has_prev = true;
        }
        out
    }

    pub fn process_interleaved(&mut self, input: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
        if src_rate == dst_rate || src_rate == 0 || dst_rate == 0 || input.len() < 2 {
            self.phase = 0.0;
            self.has_prev = false;
            return input.to_vec();
        }
        let pairs: Vec<(f32, f32)> = input.chunks_exact(2).map(|c| (c[0], c[1])).collect();
        let resampled = self.process_pairs(&pairs, src_rate, dst_rate);
        let mut out = Vec::with_capacity(resampled.len() * 2);
        for (l, r) in resampled {
            out.push(l);
            out.push(r);
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Playback, Adaptive Clock-Drift Control, PLC & Live Spectrum Engine (`cpal`)
// ---------------------------------------------------------------------------

fn frame_frames_for_rate(sample_rate: u32) -> usize {
    let sr = sample_rate.max(8_000) as usize;
    ((sr * 20) / 1000).max(160)
}

struct StreamAudioBuffer {
    samples: VecDeque<(f32, f32)>,
    pending: BTreeMap<u32, Vec<(f32, f32)>>,
    next_expected_seq: Option<u32>,
    last_frame: Vec<(f32, f32)>,
    plc_streak: u8,
    read_pos: f64,
    playout_rate: f64,
    avg_fill_frames: f64,
    volume: f32,
    muted: bool,
    priming: bool,
    fade_in_remaining: usize,
    fade_in_total: usize,
    last_l: f32,
    last_r: f32,
    bars: [f32; 14],
}

impl Default for StreamAudioBuffer {
    fn default() -> Self {
        Self {
            samples: VecDeque::with_capacity(AUDIO_FRAME_SAMPLES_PER_CH * 16),
            pending: BTreeMap::new(),
            next_expected_seq: None,
            last_frame: Vec::new(),
            plc_streak: 0,
            read_pos: 0.0,
            playout_rate: 1.0,
            avg_fill_frames: (AUDIO_FRAME_SAMPLES_PER_CH * 4) as f64,
            volume: 1.0,
            muted: false,
            priming: true,
            fade_in_remaining: 0,
            fade_in_total: 192,
            last_l: 0.0,
            last_r: 0.0,
            bars: [0.0; 14],
        }
    }
}

impl StreamAudioBuffer {
    fn enqueue_pcm_frame(&mut self, frames: Vec<(f32, f32)>) {
        if frames.is_empty() {
            return;
        }
        self.last_frame = frames.clone();
        self.plc_streak = 0;
        self.samples.extend(frames);
    }

    /// Synthesizes a smooth, boundary-crossfaded Packet Loss Concealment frame when a
    /// 1-2 packet network gap is detected via `frame_seq`, avoiding audible silence hiccups.
    fn append_plc_frame(&mut self) {
        if self.last_frame.is_empty() || self.plc_streak >= 2 {
            return;
        }
        self.plc_streak += 1;
        let atten = if self.plc_streak == 1 { 0.78_f32 } else { 0.48_f32 };
        let (tail_l, tail_r) = self
            .samples
            .back()
            .copied()
            .unwrap_or((self.last_l, self.last_r));
        let len = self.last_frame.len();
        let xfade = 48usize.min(len / 4).max(1);
        for (i, &(sl, sr)) in self.last_frame.iter().enumerate() {
            let mut l = sl * atten;
            let mut r = sr * atten;
            if i < xfade {
                let t = (i + 1) as f32 / (xfade + 1) as f32;
                l = tail_l * (1.0 - t) + l * t;
                r = tail_r * (1.0 - t) + r * t;
            }
            self.samples.push_back((l, r));
        }
    }

    fn drain_contiguous_pending(&mut self) {
        while let Some(expected) = self.next_expected_seq {
            if let Some(frames) = self.pending.remove(&expected) {
                self.enqueue_pcm_frame(frames);
                self.next_expected_seq = Some(expected.wrapping_add(1));
            } else {
                break;
            }
        }
    }

    fn earliest_pending_seq(&self, expected: u32) -> Option<u32> {
        self.pending
            .keys()
            .copied()
            .min_by_key(|&k| k.wrapping_sub(expected))
    }

    /// Advances past a genuinely missing sequence slot when later packets are already queued,
    /// inserting smooth PLC frames so playback continues seamlessly without starving.
    fn flush_earliest_pending_with_plc(&mut self) {
        let Some(expected) = self.next_expected_seq else {
            return;
        };
        let Some(earliest) = self.earliest_pending_seq(expected) else {
            return;
        };
        let gap = earliest.wrapping_sub(expected);
        if gap > 0 {
            let plc_count = gap.min(2);
            for _ in 0..plc_count {
                self.append_plc_frame();
            }
            self.next_expected_seq = Some(earliest);
        }
        self.drain_contiguous_pending();
    }

    fn push_sequenced_frame(
        &mut self,
        frame_seq: u32,
        frames: Vec<(f32, f32)>,
        frame_20ms: usize,
    ) {
        match self.next_expected_seq {
            None => {
                self.next_expected_seq = Some(frame_seq.wrapping_add(1));
                self.enqueue_pcm_frame(frames);
            }
            Some(expected) => {
                let delta = frame_seq.wrapping_sub(expected) as i32;
                if delta == 0 {
                    self.enqueue_pcm_frame(frames);
                    self.next_expected_seq = Some(expected.wrapping_add(1));
                    self.drain_contiguous_pending();
                } else if delta > 0 && delta <= 16 {
                    self.pending.insert(frame_seq, frames);
                    if self.pending.len() >= 3 {
                        self.flush_earliest_pending_with_plc();
                    }
                } else if delta < 0 && delta >= -16 {
                    // Late duplicate or already-concealed packet; ignore safely.
                } else {
                    // Stream restarted or switched sequence domain (e.g., datagram <-> uni fallback).
                    self.pending.clear();
                    self.next_expected_seq = Some(frame_seq.wrapping_add(1));
                    self.enqueue_pcm_frame(frames);
                }
            }
        }

        // Bound maximum jitter buffer to ~280ms; if a massive network stall dumps a giant burst,
        // trim smoothly back to ~120ms with a short 4ms crossfade to prevent clicks.
        let max_frames = frame_20ms * 14;
        let trim_target = frame_20ms * 6;
        if self.samples.len() > max_frames {
            let drop_n = self.samples.len().saturating_sub(trim_target);
            let prev = self.samples.front().copied().unwrap_or((self.last_l, self.last_r));
            self.samples.drain(..drop_n);
            self.read_pos = 0.0;
            let xfade = (frame_20ms / 5).clamp(32, 192).min(self.samples.len());
            for i in 0..xfade {
                let t = (i + 1) as f32 / (xfade + 1) as f32;
                let (l, r) = self.samples[i];
                self.samples[i] = (prev.0 * (1.0 - t) + l * t, prev.1 * (1.0 - t) + r * t);
            }
        }
    }
}

struct SharedMixerState {
    streams: HashMap<StreamId, StreamAudioBuffer>,
    chime_queue: VecDeque<f32>,
    master_volume: f32,
    output_sample_rate: u32,
    local_capture_bars: [f32; 14],
}

impl Default for SharedMixerState {
    fn default() -> Self {
        Self {
            streams: HashMap::new(),
            chime_queue: VecDeque::new(),
            master_volume: 1.0,
            output_sample_rate: AUDIO_SAMPLE_RATE,
            local_capture_bars: [0.0; 14],
        }
    }
}

enum AudioStreamCmd {
    EnsureOutputStarted,
    SuspendOutput,
    StartInput {
        device_name: Option<String>,
        on_frame: Box<dyn FnMut(Vec<i16>) + Send + 'static>,
        reply: crossbeam_channel::Sender<Result<()>>,
    },
    StopInput,
}

/// Full-duplex playback mixer, spectrum analyzer, and input device enumerator.
/// `cpal::Stream` is `!Send` on Windows WASAPI, so all `cpal` streams live on a dedicated
/// background OS thread (`discrab-cpal-host`), making `AudioEngine` 100% `Send + Sync`.
/// Output stream starts lazily on first room join / audio packet / chime and suspends when idle
/// so the app uses zero OS audio playback streams while waiting in the lobby.
pub struct AudioEngine {
    mixer: Arc<Mutex<SharedMixerState>>,
    output_sample_rate: Arc<AtomicU32>,
    decoders: Mutex<HashMap<StreamId, Box<dyn AudioCodec>>>,
    resamplers: Mutex<HashMap<StreamId, StereoF32Resampler>>,
    output_requested: AtomicBool,
    stream_cmd_tx: crossbeam_channel::Sender<AudioStreamCmd>,
}

impl AudioEngine {
    pub fn new() -> Self {
        let mixer = Arc::new(Mutex::new(SharedMixerState::default()));
        let output_sample_rate = Arc::new(AtomicU32::new(AUDIO_SAMPLE_RATE));
        let (stream_cmd_tx, stream_cmd_rx) = crossbeam_channel::unbounded::<AudioStreamCmd>();

        let mixer_ref = mixer.clone();
        let rate_ref = output_sample_rate.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("discrab-cpal-host".into())
            .spawn(move || {
                let mut output_stream: Option<Stream> = None;
                let mut input_stream: Option<Stream> = None;

                while let Ok(cmd) = stream_cmd_rx.recv() {
                    match cmd {
                        AudioStreamCmd::EnsureOutputStarted => {
                            if output_stream.is_some() {
                                continue;
                            }
                            match start_cpal_output(mixer_ref.clone(), rate_ref.clone()) {
                                Ok(stream) => {
                                    info!(
                                        "DisCrab V2 cpal audio playback engine started ({} Hz stereo)",
                                        rate_ref.load(Ordering::Relaxed)
                                    );
                                    output_stream = Some(stream);
                                }
                                Err(err) => {
                                    warn!(
                                        "No audio output device available; playback running in silent mode ({err})"
                                    );
                                }
                            }
                        }
                        AudioStreamCmd::SuspendOutput => {
                            output_stream = None;
                        }
                        AudioStreamCmd::StartInput {
                            device_name,
                            on_frame,
                            reply,
                        } => {
                            input_stream = None;
                            match start_cpal_input(
                                device_name.as_deref(),
                                mixer_ref.clone(),
                                on_frame,
                            ) {
                                Ok(stream) => {
                                    input_stream = Some(stream);
                                    let _ = reply.send(Ok(()));
                                }
                                Err(err) => {
                                    let _ = reply.send(Err(err));
                                }
                            }
                        }
                        AudioStreamCmd::StopInput => {
                            input_stream = None;
                        }
                    }
                }

                drop(input_stream);
                drop(output_stream);
            })
        {
            warn!("Failed to spawn discrab-cpal-host audio thread: {err}");
        }

        Self {
            mixer,
            output_sample_rate,
            decoders: Mutex::new(HashMap::new()),
            resamplers: Mutex::new(HashMap::new()),
            output_requested: AtomicBool::new(false),
            stream_cmd_tx,
        }
    }

    /// Starts the `cpal` output playback stream if not already running.
    pub fn ensure_output_started(&self) {
        if !self.output_requested.swap(true, Ordering::AcqRel) {
            let _ = self.stream_cmd_tx.send(AudioStreamCmd::EnsureOutputStarted);
        }
    }

    /// Suspends and releases the `cpal` output stream when leaving a room (0% idle audio CPU).
    pub fn suspend_output(&self) {
        self.output_requested.store(false, Ordering::Release);
        let _ = self.stream_cmd_tx.send(AudioStreamCmd::SuspendOutput);
        let mut st = self.mixer.lock();
        st.streams.clear();
        st.chime_queue.clear();
        st.local_capture_bars = [0.0; 14];
        drop(st);
        self.decoders.lock().clear();
        self.resamplers.lock().clear();
    }

    /// Lists available audio input devices (microphones, USB HDMI capture card audio lines).
    pub fn enumerate_inputs(&self) -> Vec<AudioInputDescriptor> {
        let host = cpal::default_host();
        let default_name = host
            .default_input_device()
            .and_then(|d| d.name().ok())
            .unwrap_or_default();

        let mut list = Vec::new();
        if let Ok(devices) = host.input_devices() {
            for (idx, dev) in devices.enumerate() {
                if let Ok(name) = dev.name() {
                    let is_default = name == default_name;
                    list.push(AudioInputDescriptor {
                        id: format!("in-{idx}-{name}"),
                        name,
                        is_default,
                    });
                }
            }
        }
        list
    }

    /// Starts capturing PCM audio from a named `cpal` input device (mic or capture card audio)
    /// and invokes `on_frame` with 20ms interleaved i16 stereo chunks (48 kHz).
    pub fn start_input_capture<F>(&self, device_name: Option<&str>, on_frame: F) -> Result<()>
    where
        F: FnMut(Vec<i16>) + Send + 'static,
    {
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        self.stream_cmd_tx
            .send(AudioStreamCmd::StartInput {
                device_name: device_name.map(|s| s.to_string()),
                on_frame: Box::new(on_frame),
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Thread de audio indisponivel"))?;
        reply_rx
            .recv()
            .map_err(|_| anyhow!("Falha ao iniciar captura de entrada de audio"))?
    }

    pub fn stop_input_capture(&self) {
        let _ = self.stream_cmd_tx.send(AudioStreamCmd::StopInput);
    }

    /// Updates and returns the local WASAPI / microphone spectrum bars shown in the UI visualizer.
    pub fn update_local_pcm_bars(&self, pcm_i16_stereo: &[i16]) -> [f32; 14] {
        let bars = compute_14_band_levels_i16(pcm_i16_stereo);
        let mut st = self.mixer.lock();
        for i in 0..14 {
            st.local_capture_bars[i] = st.local_capture_bars[i] * 0.45 + bars[i] * 0.55;
        }
        st.local_capture_bars
    }

    /// Decodes an incoming compressed audio packet, resamples without drift outside the mixer lock,
    /// enqueues it into the sequence-aware adaptive jitter buffer, and returns smoothed spectrum bars.
    pub fn push_remote_encoded_audio(
        &self,
        stream_id: &StreamId,
        frame_seq: u32,
        codec_flag: u8,
        payload: &[u8],
    ) -> [f32; 14] {
        self.ensure_output_started();
        let pcm = {
            let mut decs = self.decoders.lock();
            let decoder = decs.entry(stream_id.clone()).or_insert_with(|| {
                if (codec_flag & AUDIO_FLAG_ADPCM) != 0 {
                    Box::new(ImaAdpcmStereoCodec)
                } else {
                    create_default_audio_codec()
                }
            });
            match decoder.decode_frame(payload) {
                Ok(p) => p,
                Err(_) => return [0.0; 14],
            }
        };

        let bars = compute_14_band_levels_i16(&pcm);
        let out_rate = self.output_sample_rate.load(Ordering::Relaxed).max(8_000);
        let raw_pairs: Vec<(f32, f32)> = pcm
            .chunks_exact(2)
            .map(|c| (c[0] as f32 / 32768.0, c[1] as f32 / 32768.0))
            .collect();
        let ready = if out_rate != AUDIO_SAMPLE_RATE {
            let mut resamplers = self.resamplers.lock();
            let rs = resamplers.entry(stream_id.clone()).or_default();
            rs.process_pairs(&raw_pairs, AUDIO_SAMPLE_RATE, out_rate)
        } else {
            raw_pairs
        };

        let frame_20ms = frame_frames_for_rate(out_rate);
        let mut st = self.mixer.lock();
        let buf = st.streams.entry(stream_id.clone()).or_default();
        buf.push_sequenced_frame(frame_seq, ready, frame_20ms);
        for i in 0..14 {
            buf.bars[i] = buf.bars[i] * 0.4 + bars[i] * 0.6;
        }
        buf.bars
    }

    pub fn set_stream_volume(&self, stream_id: &StreamId, volume: f32, muted: bool) {
        let mut st = self.mixer.lock();
        let entry = st.streams.entry(stream_id.clone()).or_default();
        entry.volume = volume.clamp(0.0, 2.0);
        entry.muted = muted;
    }

    pub fn remove_stream(&self, stream_id: &StreamId) {
        self.mixer.lock().streams.remove(stream_id);
        self.decoders.lock().remove(stream_id);
        self.resamplers.lock().remove(stream_id);
    }

    pub fn stream_spectrum_bars(&self, stream_id: &StreamId) -> [f32; 14] {
        self.mixer
            .lock()
            .streams
            .get(stream_id)
            .map(|s| s.bars)
            .unwrap_or([0.0; 14])
    }

    pub fn local_spectrum_bars(&self) -> [f32; 14] {
        self.mixer.lock().local_capture_bars
    }

    /// Synthesizes crisp, gentle presence chimes (Join / Leave / Chat ping) directly into the mixer.
    pub fn play_presence_chime(&self, kind: PresenceSoundKind) {
        self.ensure_output_started();
        let notes: &[(f32, f32)] = match kind {
            PresenceSoundKind::Join => &[(587.33, 0.08), (880.0, 0.14)],
            PresenceSoundKind::Leave => &[(523.25, 0.08), (349.23, 0.14)],
            PresenceSoundKind::ChatPing => &[(783.99, 0.07)],
        };

        let out_rate = self.output_sample_rate.load(Ordering::Relaxed).max(8_000);
        let mut chime = Vec::new();
        for &(freq, dur_s) in notes {
            let frames = (out_rate as f32 * dur_s) as usize;
            for i in 0..frames {
                let t = i as f32 / out_rate as f32;
                let env = (1.0 - (i as f32 / frames as f32)).powf(1.6) * 0.18;
                let sample = (2.0 * std::f32::consts::PI * freq * t).sin() * env;
                chime.push(sample);
                chime.push(sample);
            }
        }

        let mut st = self.mixer.lock();
        st.chime_queue.extend(chime);
    }
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

fn push_interleaved_f32(
    data: &[f32],
    channels: usize,
    in_sample_rate: u32,
    resampler: &mut StereoF32Resampler,
    accum: &mut Vec<i16>,
    mixer_ref: &Arc<Mutex<SharedMixerState>>,
    on_frame: &mut dyn FnMut(Vec<i16>),
) {
    let mut stereo_f32 = Vec::with_capacity((data.len() / channels.max(1)) * 2);
    if channels == 1 {
        for &s in data {
            let v = s.clamp(-1.0, 1.0);
            stereo_f32.push(v);
            stereo_f32.push(v);
        }
    } else {
        for frame in data.chunks_exact(channels) {
            stereo_f32.push(frame[0].clamp(-1.0, 1.0));
            stereo_f32.push(frame[1].clamp(-1.0, 1.0));
        }
    }

    let resampled = if in_sample_rate != AUDIO_SAMPLE_RATE && in_sample_rate > 0 {
        resampler.process_interleaved(&stereo_f32, in_sample_rate, AUDIO_SAMPLE_RATE)
    } else {
        stereo_f32
    };

    for s in resampled {
        accum.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
    }

    while accum.len() >= AUDIO_FRAME_INTERLEAVED {
        let chunk: Vec<i16> = accum.drain(..AUDIO_FRAME_INTERLEAVED).collect();
        let bars = compute_14_band_levels_i16(&chunk);
        {
            let mut st = mixer_ref.lock();
            for i in 0..14 {
                st.local_capture_bars[i] = st.local_capture_bars[i] * 0.45 + bars[i] * 0.55;
            }
        }
        on_frame(chunk);
    }
}

fn start_cpal_input(
    device_name: Option<&str>,
    mixer_ref: Arc<Mutex<SharedMixerState>>,
    mut on_frame: Box<dyn FnMut(Vec<i16>) + Send + 'static>,
) -> Result<Stream> {
    let host = cpal::default_host();
    let device = if let Some(target) = device_name {
        host.input_devices()
            .ok()
            .and_then(|mut it| it.find(|d| d.name().map(|n| n == target).unwrap_or(false)))
            .or_else(|| host.default_input_device())
    } else {
        host.default_input_device()
    }
    .ok_or_else(|| anyhow!("Nenhum dispositivo de entrada de audio encontrado"))?;

    let default_cfg = device
        .default_input_config()
        .map_err(|e| anyhow!("Falha ao ler config do dispositivo de audio: {e}"))?;
    let channels = default_cfg.channels() as usize;
    let in_sample_rate = default_cfg.sample_rate().0;
    let sample_format = default_cfg.sample_format();
    let config: StreamConfig = default_cfg.into();

    let mut accum: Vec<i16> = Vec::with_capacity(AUDIO_FRAME_INTERLEAVED * 2);
    let mut resampler = StereoF32Resampler::new();

    let stream = match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            &config,
            move |data: &[f32], _| {
                push_interleaved_f32(
                    data,
                    channels,
                    in_sample_rate,
                    &mut resampler,
                    &mut accum,
                    &mixer_ref,
                    on_frame.as_mut(),
                );
            },
            |err| warn!("cpal input stream error: {err}"),
            None,
        )?,
        SampleFormat::I16 => device.build_input_stream(
            &config,
            move |data: &[i16], _| {
                let floats: Vec<f32> = data.iter().map(|&s| s as f32 / 32768.0).collect();
                push_interleaved_f32(
                    &floats,
                    channels,
                    in_sample_rate,
                    &mut resampler,
                    &mut accum,
                    &mixer_ref,
                    on_frame.as_mut(),
                );
            },
            |err| warn!("cpal input stream error: {err}"),
            None,
        )?,
        _ => return Err(anyhow!("Formato de audio de entrada nao suportado")),
    };

    stream.play()?;
    Ok(stream)
}

fn start_cpal_output(
    mixer: Arc<Mutex<SharedMixerState>>,
    output_sample_rate_atomic: Arc<AtomicU32>,
) -> Result<Stream> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| anyhow!("No default audio output device"))?;
    let default_cfg = device.default_output_config()?;
    let channels = default_cfg.channels() as usize;
    let out_sample_rate = default_cfg.sample_rate().0;
    let format = default_cfg.sample_format();
    let config: StreamConfig = default_cfg.into();

    output_sample_rate_atomic.store(out_sample_rate, Ordering::Relaxed);
    mixer.lock().output_sample_rate = out_sample_rate;
    info!("DisCrab V2 cpal audio output configured: {out_sample_rate} Hz, {channels} ch");

    let stream = match format {
        SampleFormat::F32 => device.build_output_stream(
            &config,
            move |out: &mut [f32], _| {
                mix_output_buffer(out, channels, &mixer);
            },
            |err| warn!("cpal output stream error: {err}"),
            None,
        )?,
        SampleFormat::I16 => device.build_output_stream(
            &config,
            move |out: &mut [i16], _| {
                let mut temp = vec![0.0f32; out.len()];
                mix_output_buffer(&mut temp, channels, &mixer);
                for (dst, src) in out.iter_mut().zip(temp.iter()) {
                    *dst = (src.clamp(-1.0, 1.0) * 32767.0) as i16;
                }
            },
            |err| warn!("cpal output stream error: {err}"),
            None,
        )?,
        _ => return Err(anyhow!("Unsupported output audio sample format")),
    };

    stream.play()?;
    Ok(stream)
}

fn mix_output_buffer(out: &mut [f32], out_channels: usize, mixer: &Arc<Mutex<SharedMixerState>>) {
    let mut st = mixer.lock();
    let frame_20ms = frame_frames_for_rate(st.output_sample_rate);
    // Prime to 80 ms (4 x 20 ms frames) to absorb residential Wi-Fi jitter & video keyframe bursts,
    // and keep buffer centered at ~80 ms via gentle inaudible adaptive clock-drift resampling.
    let prime_frames = frame_20ms * 4;
    let target_frames = (frame_20ms * 4) as f64;
    let fade_frames = (frame_20ms / 5).clamp(48, 192); // ~4 ms anti-click ramp

    // Flush any pending out-of-order packets before deciding whether a stream is starving.
    for stream_buf in st.streams.values_mut() {
        if !stream_buf.pending.is_empty() && stream_buf.samples.len() < frame_20ms * 2 {
            stream_buf.flush_earliest_pending_with_plc();
        }
    }

    if st.chime_queue.is_empty()
        && st.streams.values().all(|s| {
            s.muted
                || (s.samples.is_empty() && s.last_l.abs() < 1e-4 && s.last_r.abs() < 1e-4)
                || (s.priming
                    && s.samples.len() < prime_frames
                    && s.last_l.abs() < 1e-4
                    && s.last_r.abs() < 1e-4)
        })
    {
        // Drain muted stream buffers so they stay bounded, then fast-path zero fill.
        let frames = out.len() / out_channels.max(1);
        for stream_buf in st.streams.values_mut() {
            if stream_buf.muted {
                let drain_n = frames.min(stream_buf.samples.len());
                stream_buf.samples.drain(..drain_n);
                stream_buf.read_pos = 0.0;
            }
        }
        out.fill(0.0);
        return;
    }

    // Per-callback adaptive clock-drift rate controller (+/-1.5% max — completely inaudible).
    // Prevents periodic ~10s underruns/overflows caused by motherboard vs USB DAC crystal drift.
    for stream_buf in st.streams.values_mut() {
        if !stream_buf.priming {
            let cur_fill = stream_buf.samples.len() as f64;
            stream_buf.avg_fill_frames = stream_buf.avg_fill_frames * 0.94 + cur_fill * 0.06;
            let err_frames = (stream_buf.avg_fill_frames - target_frames) / (frame_20ms as f64);
            let target_rate = if err_frames > 0.65 {
                // Drifting high (> 93 ms): play imperceptibly faster to stay low-latency without drops
                (1.0 + (err_frames - 0.65) * 0.0045).clamp(1.0, 1.015)
            } else if err_frames < -0.65 {
                // Drifting low (< 67 ms): play imperceptibly slower so buffer refills before underrunning
                (1.0 + (err_frames + 0.65) * 0.0055).clamp(0.985, 1.0)
            } else {
                1.0
            };
            stream_buf.playout_rate = stream_buf.playout_rate * 0.90 + target_rate * 0.10;
        } else {
            stream_buf.playout_rate = 1.0;
        }
    }

    let master = st.master_volume;

    for frame in out.chunks_exact_mut(out_channels) {
        let mut l = 0.0f32;
        let mut r = 0.0f32;

        for stream_buf in st.streams.values_mut() {
            if stream_buf.priming {
                if stream_buf.samples.len() >= prime_frames {
                    stream_buf.priming = false;
                    stream_buf.read_pos = 0.0;
                    stream_buf.playout_rate = 1.0;
                    stream_buf.avg_fill_frames = stream_buf.samples.len() as f64;
                    stream_buf.fade_in_total = fade_frames;
                    stream_buf.fade_in_remaining = fade_frames;
                } else {
                    stream_buf.last_l *= 0.992;
                    stream_buf.last_r *= 0.992;
                    if !stream_buf.muted {
                        l += stream_buf.last_l * stream_buf.volume;
                        r += stream_buf.last_r * stream_buf.volume;
                    }
                    continue;
                }
            }

            if stream_buf.samples.len() >= 2 {
                let frac = stream_buf.read_pos as f32;
                let (l0, r0) = stream_buf.samples[0];
                let (l1, r1) = stream_buf.samples[1];
                let mut sl = l0 + (l1 - l0) * frac;
                let mut sr = r0 + (r1 - r0) * frac;

                if stream_buf.fade_in_remaining > 0 {
                    let done = stream_buf
                        .fade_in_total
                        .saturating_sub(stream_buf.fade_in_remaining);
                    let gain = (done as f32) / (stream_buf.fade_in_total.max(1) as f32);
                    sl *= gain;
                    sr *= gain;
                    stream_buf.fade_in_remaining -= 1;
                }

                stream_buf.read_pos += stream_buf.playout_rate;
                while stream_buf.read_pos >= 1.0 && !stream_buf.samples.is_empty() {
                    stream_buf.samples.pop_front();
                    stream_buf.read_pos -= 1.0;
                }

                stream_buf.last_l = sl;
                stream_buf.last_r = sr;
                if !stream_buf.muted {
                    l += sl * stream_buf.volume;
                    r += sr * stream_buf.volume;
                }
            } else if let Some((sl, sr)) = stream_buf.samples.pop_front() {
                stream_buf.read_pos = 0.0;
                stream_buf.last_l = sl;
                stream_buf.last_r = sr;
                if !stream_buf.muted {
                    l += sl * stream_buf.volume;
                    r += sr * stream_buf.volume;
                }
            } else {
                // Genuine network blackout / sender paused: ultra-smooth ~8ms decay (zero pop)
                // and re-prime before resuming with a 4ms anti-click fade-in.
                stream_buf.priming = true;
                stream_buf.read_pos = 0.0;
                stream_buf.last_l *= 0.992;
                stream_buf.last_r *= 0.992;
                if !stream_buf.muted {
                    l += stream_buf.last_l * stream_buf.volume;
                    r += stream_buf.last_r * stream_buf.volume;
                }
            }
        }

        if let Some(cl) = st.chime_queue.pop_front() {
            let cr = st.chime_queue.pop_front().unwrap_or(cl);
            l += cl;
            r += cr;
        }

        // Gentle soft limiter (`tanh`) prevents clipping when multiple streams play simultaneously.
        l = (l * master).tanh();
        r = (r * master).tanh();

        if out_channels == 1 {
            frame[0] = (l + r) * 0.5;
        } else {
            frame[0] = l;
            frame[1] = r;
            for extra in &mut frame[2..] {
                *extra = 0.0;
            }
        }
    }
}

/// Computes 14 animated visualizer bar levels (`0.0..=1.0`) from an interleaved i16 stereo buffer.
pub fn compute_14_band_levels_i16(pcm_i16: &[i16]) -> [f32; 14] {
    let mut bars = [0.0f32; 14];
    if pcm_i16.is_empty() {
        return bars;
    }
    let chunk_size = (pcm_i16.len() / 14).max(1);
    for (idx, bar) in bars.iter_mut().enumerate() {
        let start = idx * chunk_size;
        let end = (start + chunk_size).min(pcm_i16.len());
        if start >= end {
            break;
        }
        let mut sum_sq = 0.0f64;
        for &s in &pcm_i16[start..end] {
            let norm = s as f64 / 32768.0;
            sum_sq += norm * norm;
        }
        let rms = (sum_sq / (end - start) as f64).sqrt() as f32;
        *bar = (rms * 3.8).clamp(0.0, 1.0);
    }
    bars
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ima_adpcm_stereo_roundtrip() {
        let mut codec = ImaAdpcmStereoCodec;
        let mut pcm = Vec::with_capacity(AUDIO_FRAME_INTERLEAVED);
        for i in 0..AUDIO_FRAME_SAMPLES_PER_CH {
            let t = i as f32 / AUDIO_SAMPLE_RATE as f32;
            let l = ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 14000.0) as i16;
            let r = ((2.0 * std::f32::consts::PI * 660.0 * t).sin() * 12000.0) as i16;
            pcm.push(l);
            pcm.push(r);
        }

        let encoded = codec.encode_frame(&pcm).expect("encode");
        // 4:1 compression check (1920 * 2 = 3840 bytes -> ~967 bytes)
        assert!(encoded.len() < pcm.len());
        let decoded = codec.decode_frame(&encoded).expect("decode");
        assert_eq!(decoded.len(), pcm.len());
    }

    #[test]
    fn audio_engine_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<AudioEngine>();
    }

    #[test]
    fn zero_drift_resampler_44100_to_48000() {
        let mut rs = StereoF32Resampler::new();
        let mut total_out = 0usize;
        // 100 chunks of 441 frames (10 ms @ 44.1 kHz = 1.000 s total -> 48,000 frames @ 48 kHz)
        let chunk = vec![(0.25_f32, -0.25_f32); 441];
        for _ in 0..100 {
            total_out += rs.process_pairs(&chunk, 44_100, 48_000).len();
        }
        assert!(
            (total_out as isize - 48_000).abs() <= 2,
            "expected ~48000 frames, got {total_out}"
        );
    }

    #[test]
    fn jitter_buffer_reorders_and_conceals_single_drop() {
        let mut buf = StreamAudioBuffer::default();
        let f0 = vec![(0.1_f32, 0.1_f32); 960];
        let f1 = vec![(0.2_f32, 0.2_f32); 960];
        let f2 = vec![(0.3_f32, 0.3_f32); 960];

        // Arrive out-of-order: 0, 2, 1 -> all 3 reordered cleanly with zero loss
        buf.push_sequenced_frame(0, f0.clone(), 960);
        buf.push_sequenced_frame(2, f2.clone(), 960);
        assert_eq!(buf.samples.len(), 960);
        buf.push_sequenced_frame(1, f1.clone(), 960);
        assert_eq!(buf.samples.len(), 960 * 3);

        // Now drop seq 3 completely, send 4, 5, 6 -> should conceal 3 with PLC + release 4, 5, 6
        buf.push_sequenced_frame(4, f0.clone(), 960);
        buf.push_sequenced_frame(5, f1.clone(), 960);
        buf.push_sequenced_frame(6, f2.clone(), 960);
        assert_eq!(buf.samples.len(), 960 * 7);
    }
}
