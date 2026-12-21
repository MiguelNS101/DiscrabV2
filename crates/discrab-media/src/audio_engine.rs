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
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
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
// Playback & Live Spectrum Engine (`cpal`)
// ---------------------------------------------------------------------------

struct StreamAudioBuffer {
    samples: VecDeque<f32>,
    volume: f32,
    muted: bool,
    priming: bool,
    last_l: f32,
    last_r: f32,
    bars: [f32; 14],
}

impl Default for StreamAudioBuffer {
    fn default() -> Self {
        Self {
            samples: VecDeque::with_capacity(AUDIO_FRAME_INTERLEAVED * 12),
            volume: 1.0,
            muted: false,
            priming: true,
            last_l: 0.0,
            last_r: 0.0,
            bars: [0.0; 14],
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

fn frame_interleaved_for_rate(sample_rate: u32) -> usize {
    let sr = sample_rate.max(8_000) as usize;
    ((sr * 20) / 1000).max(160) * AUDIO_CHANNELS
}

fn resample_stereo_f32(input: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if src_rate == dst_rate || src_rate == 0 || dst_rate == 0 || input.len() < 2 {
        return input.to_vec();
    }
    let src_frames = input.len() / 2;
    let dst_frames = ((src_frames as u64 * dst_rate as u64) / src_rate as u64).max(1) as usize;
    let mut out = Vec::with_capacity(dst_frames * 2);
    let ratio = src_rate as f64 / dst_rate as f64;
    for i in 0..dst_frames {
        let pos = i as f64 * ratio;
        let idx = (pos as usize).min(src_frames.saturating_sub(1));
        let next = (idx + 1).min(src_frames.saturating_sub(1));
        let frac = (pos - idx as f64) as f32;
        let l = input[idx * 2] * (1.0 - frac) + input[next * 2] * frac;
        let r = input[idx * 2 + 1] * (1.0 - frac) + input[next * 2 + 1] * frac;
        out.push(l);
        out.push(r);
    }
    out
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
    decoders: Mutex<HashMap<StreamId, Box<dyn AudioCodec>>>,
    output_requested: AtomicBool,
    stream_cmd_tx: crossbeam_channel::Sender<AudioStreamCmd>,
}

impl AudioEngine {
    pub fn new() -> Self {
        let mixer = Arc::new(Mutex::new(SharedMixerState::default()));
        let (stream_cmd_tx, stream_cmd_rx) = crossbeam_channel::unbounded::<AudioStreamCmd>();

        let mixer_ref = mixer.clone();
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
                            match start_cpal_output(mixer_ref.clone()) {
                                Ok(stream) => {
                                    info!(
                                        "DisCrab V2 cpal audio playback engine started (48 kHz stereo)"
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
            decoders: Mutex::new(HashMap::new()),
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
        self.decoders.lock().clear();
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

    /// Updates the local WASAPI / microphone spectrum bars shown in the UI visualizer.
    pub fn update_local_pcm_bars(&self, pcm_i16_stereo: &[i16]) {
        let bars = compute_14_band_levels_i16(pcm_i16_stereo);
        let mut st = self.mixer.lock();
        for i in 0..14 {
            st.local_capture_bars[i] = st.local_capture_bars[i] * 0.45 + bars[i] * 0.55;
        }
    }

    /// Decodes an incoming compressed audio packet and enqueues it for playback under `stream_id`.
    pub fn push_remote_encoded_audio(&self, stream_id: &StreamId, codec_flag: u8, payload: &[u8]) {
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
                Err(_) => return,
            }
        };

        let bars = compute_14_band_levels_i16(&pcm);
        let out_rate = self.mixer.lock().output_sample_rate;
        let raw_f32: Vec<f32> = pcm.into_iter().map(|s| s as f32 / 32768.0).collect();
        let ready = if out_rate != AUDIO_SAMPLE_RATE {
            resample_stereo_f32(&raw_f32, AUDIO_SAMPLE_RATE, out_rate)
        } else {
            raw_f32
        };

        // Bound jitter buffer to ~240ms max and always trim even stereo pairs to prevent L/R channel swaps.
        let max_buffered = frame_interleaved_for_rate(out_rate) * 12;
        let mut st = self.mixer.lock();
        let buf = st.streams.entry(stream_id.clone()).or_default();
        if buf.samples.len() + ready.len() > max_buffered {
            let excess = ((buf.samples.len() + ready.len()).saturating_sub(max_buffered) + 1) & !1;
            let drain_n = excess.min(buf.samples.len() & !1);
            buf.samples.drain(..drain_n);
        }
        buf.samples.extend(ready);
        for i in 0..14 {
            buf.bars[i] = buf.bars[i] * 0.4 + bars[i] * 0.6;
        }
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

        let out_rate = self.mixer.lock().output_sample_rate.max(8_000);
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
        resample_stereo_f32(&stereo_f32, in_sample_rate, AUDIO_SAMPLE_RATE)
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

    let stream = match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            &config,
            move |data: &[f32], _| {
                push_interleaved_f32(
                    data,
                    channels,
                    in_sample_rate,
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

fn start_cpal_output(mixer: Arc<Mutex<SharedMixerState>>) -> Result<Stream> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| anyhow!("No default audio output device"))?;
    let default_cfg = device.default_output_config()?;
    let channels = default_cfg.channels() as usize;
    let out_sample_rate = default_cfg.sample_rate().0;
    let format = default_cfg.sample_format();
    let config: StreamConfig = default_cfg.into();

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
    let prime_samples = frame_interleaved_for_rate(st.output_sample_rate) * 3;
    if st.chime_queue.is_empty()
        && st.streams.values().all(|s| {
            s.muted
                || (s.samples.is_empty() && s.last_l.abs() < 1e-4 && s.last_r.abs() < 1e-4)
                || (s.priming
                    && s.samples.len() < prime_samples
                    && s.last_l.abs() < 1e-4
                    && s.last_r.abs() < 1e-4)
        })
    {
        // Drain any muted stream buffers in even stereo pairs so they don't grow, then fast-path zero fill.
        let frames = out.len() / out_channels.max(1);
        for stream_buf in st.streams.values_mut() {
            if stream_buf.muted {
                let drain_n = (frames * 2).min(stream_buf.samples.len() & !1);
                stream_buf.samples.drain(..drain_n);
            }
        }
        out.fill(0.0);
        return;
    }
    let master = st.master_volume;

    for frame in out.chunks_exact_mut(out_channels) {
        let mut l = 0.0f32;
        let mut r = 0.0f32;

        for stream_buf in st.streams.values_mut() {
            if stream_buf.priming {
                if stream_buf.samples.len() >= prime_samples {
                    stream_buf.priming = false;
                } else {
                    stream_buf.last_l *= 0.92;
                    stream_buf.last_r *= 0.92;
                    if !stream_buf.muted {
                        l += stream_buf.last_l * stream_buf.volume;
                        r += stream_buf.last_r * stream_buf.volume;
                    }
                    continue;
                }
            }

            if stream_buf.samples.len() >= 2 {
                let sl = stream_buf.samples.pop_front().unwrap_or(0.0);
                let sr = stream_buf.samples.pop_front().unwrap_or(sl);
                stream_buf.last_l = sl;
                stream_buf.last_r = sr;
                if !stream_buf.muted {
                    l += sl * stream_buf.volume;
                    r += sr * stream_buf.volume;
                }
            } else {
                // Smoothly decay on jitter underrun and re-prime 60ms to prevent audible clicks/stutters.
                stream_buf.priming = true;
                stream_buf.last_l *= 0.92;
                stream_buf.last_r *= 0.92;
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
}
