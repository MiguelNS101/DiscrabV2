//! Multi-source Webcam & USB HDMI Capture Card manager powered by `nokhwa` (Media Foundation on Windows).
//!
//! Designed for reliable simultaneous multi-camera capture (e.g. USB HDMI Capture Card + Webcam):
//! - Initializes COM (`COINIT_MULTITHREADED`) per capture thread and pins Windows Media Foundation
//!   (`MFStartup`) for process lifetime so `nokhwa`'s global `INITIALIZED`/`CAMERA_REFCNT` teardown
//!   can never kill another active camera.
//! - Serializes only device open/close (`CAMERA_LIFECYCLE_LOCK`) while capturing frames in parallel.
//! - Prefers compressed `MJPEG` first (10-20x lower USB isochronous bandwidth than uncompressed
//!   `YUYV`/`NV12`) and builds a progressive lower-bandwidth fallback ladder, verifying an actual
//!   decoded frame before committing to a format (plus automatic recovery if a device loses signal).

use crate::types::RawVideoFrame;
use anyhow::{anyhow, Result};
use crossbeam_channel::Sender;
use nokhwa::pixel_format::{RgbAFormat, RgbFormat};
use nokhwa::utils::{
    ApiBackend, CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType,
};
use nokhwa::{query, Camera};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// Serializes Windows Media Foundation device enumeration / activation / teardown across threads
/// (protecting `nokhwa-bindings-windows`'s non-atomic `CAMERA_REFCNT`) without blocking parallel
/// frame reads.
static CAMERA_LIFECYCLE_LOCK: Mutex<()> = Mutex::new(());

#[cfg(windows)]
fn ensure_windows_mf_pinned() {
    use std::sync::OnceLock;
    use windows::Win32::Media::MediaFoundation::{
        MFStartup, MFSTARTUP_NOSOCKET, MF_API_VERSION,
    };
    static MF_PINNED: OnceLock<()> = OnceLock::new();
    MF_PINNED.get_or_init(|| unsafe {
        let _ = MFStartup(MF_API_VERSION, MFSTARTUP_NOSOCKET);
    });
}

#[cfg(not(windows))]
fn ensure_windows_mf_pinned() {}

#[cfg(windows)]
struct ComThreadGuard {
    should_uninit: bool,
}

#[cfg(windows)]
impl ComThreadGuard {
    fn enter() -> Self {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        let ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().is_ok() };
        Self { should_uninit: ok }
    }
}

#[cfg(windows)]
impl Drop for ComThreadGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(not(windows))]
struct ComThreadGuard;

#[cfg(not(windows))]
impl ComThreadGuard {
    fn enter() -> Self {
        Self
    }
}

#[derive(Debug, Clone)]
pub struct CameraDescriptor {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub is_capture_card: bool,
}

struct ActiveCameraWorker {
    stop_flag: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<()>>,
}

/// Manages multiple concurrent webcam and USB HDMI capture card feeds (each bound to its own `stream_id`).
#[derive(Default)]
pub struct CameraCaptureManager {
    workers: Mutex<HashMap<u16, ActiveCameraWorker>>,
}

impl CameraCaptureManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queries all connected webcams and USB/HDMI capture cards on the host system.
    pub fn enumerate_cameras(&self) -> Result<Vec<CameraDescriptor>> {
        let _com = ComThreadGuard::enter();
        ensure_windows_mf_pinned();
        let cameras = {
            let _lock = CAMERA_LIFECYCLE_LOCK.lock();
            query(ApiBackend::Auto)
                .map_err(|e| anyhow!("Falha ao consultar cameras/placas de captura: {e}"))?
        };

        let mut list = Vec::with_capacity(cameras.len());
        for (fallback_idx, info) in cameras.into_iter().enumerate() {
            let index = match info.index() {
                CameraIndex::Index(i) => *i,
                CameraIndex::String(_) => fallback_idx as u32,
            };
            let name = info.human_name();
            let description = info.description().to_string();
            let lower = format!("{name} {description}").to_lowercase();
            let is_capture_card = lower.contains("capture")
                || lower.contains("hdmi")
                || lower.contains("cam link")
                || lower.contains("elgato")
                || lower.contains("avermedia")
                || lower.contains("usb video")
                || lower.contains("uvc");

            list.push(CameraDescriptor {
                index,
                name,
                description,
                is_capture_card,
            });
        }
        Ok(list)
    }

    /// Starts capturing a camera or USB HDMI capture card on a dedicated thread, streaming RGBA8 frames.
    pub fn start_camera(
        &self,
        stream_id: u16,
        device_index: u32,
        target_width: u32,
        target_height: u32,
        target_fps: u32,
        frame_tx: Sender<RawVideoFrame>,
    ) -> Result<()> {
        self.stop_camera(stream_id);

        let other_cameras_active = !self.workers.lock().is_empty();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = stop_flag.clone();
        let fps = target_fps.clamp(15, 60);
        let req_w = target_width.clamp(320, 1920);
        let req_h = target_height.clamp(240, 1080);
        let (init_tx, init_rx) = crossbeam_channel::bounded::<Result<()>>(1);

        let handle = std::thread::Builder::new()
            .name(format!("discrab-cam-{stream_id}"))
            .spawn(move || {
                let _com = ComThreadGuard::enter();
                ensure_windows_mf_pinned();

                let format_ladder =
                    probe_ranked_camera_formats(device_index, req_w, req_h, fps, other_cameras_active);

                let (mut camera, mut active_tier, first_frame) = match open_camera_with_verified_frame(
                    device_index,
                    &format_ladder,
                    0,
                    &stop_clone,
                ) {
                    Ok(opened) => {
                        let _ = init_tx.send(Ok(()));
                        opened
                    }
                    Err(err) => {
                        warn!("Camera #{device_index} failed to initialize: {err}");
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };

                info!(
                    "Camera/Capture card #{device_index} started on stream {stream_id} ({}x{} {:?} @{}fps)",
                    first_frame.0,
                    first_frame.1,
                    camera.camera_format().format(),
                    camera.camera_format().frame_rate()
                );

                let started_at = Instant::now();
                let _ = frame_tx.try_send(RawVideoFrame::new(
                    first_frame.0,
                    first_frame.1,
                    first_frame.2,
                    0,
                ));

                let min_interval = Duration::from_secs_f64(1.0 / fps as f64);
                let mut consecutive_errors: u32 = 0;

                while !stop_clone.load(Ordering::Relaxed) {
                    let loop_start = Instant::now();
                    match camera.frame() {
                        Ok(buffer) => {
                            if frame_tx.is_full() {
                                consecutive_errors = 0;
                                continue;
                            }
                            if let Some((w, h, rgba)) = decode_camera_buffer_to_rgba(&buffer) {
                                consecutive_errors = 0;
                                let ts = started_at.elapsed().as_micros() as u64;
                                let _ = frame_tx.try_send(RawVideoFrame::new(w, h, rgba, ts));
                            } else {
                                consecutive_errors = consecutive_errors.saturating_add(1);
                            }
                        }
                        Err(err) => {
                            consecutive_errors = consecutive_errors.saturating_add(1);
                            if consecutive_errors == 1 || consecutive_errors % 10 == 0 {
                                warn!(
                                    "Camera #{device_index} frame read error (#{consecutive_errors}): {err}"
                                );
                            }
                            std::thread::sleep(Duration::from_millis(40));
                        }
                    }

                    // Automatic signal recovery: if USB bandwidth/driver stalls mid-stream, drop
                    // the dead Media Foundation handle and step down to a lower-bandwidth format.
                    if consecutive_errors >= 15 && !stop_clone.load(Ordering::Relaxed) {
                        warn!(
                            "Camera #{device_index} lost signal after {consecutive_errors} errors; attempting lower-bandwidth recovery"
                        );
                        let next_tier = if format_ladder.is_empty() {
                            0
                        } else {
                            (active_tier + 1) % format_ladder.len()
                        };
                        {
                            let _lock = CAMERA_LIFECYCLE_LOCK.lock();
                            let _ = camera.stop_stream();
                            drop(camera);
                        }
                        match open_camera_with_verified_frame(
                            device_index,
                            &format_ladder,
                            next_tier,
                            &stop_clone,
                        ) {
                            Ok((new_cam, new_tier, recovered_frame)) => {
                                info!(
                                    "Camera #{device_index} recovered signal ({}x{} {:?} @{}fps)",
                                    recovered_frame.0,
                                    recovered_frame.1,
                                    new_cam.camera_format().format(),
                                    new_cam.camera_format().frame_rate()
                                );
                                camera = new_cam;
                                active_tier = new_tier;
                                consecutive_errors = 0;
                                let ts = started_at.elapsed().as_micros() as u64;
                                let _ = frame_tx.try_send(RawVideoFrame::new(
                                    recovered_frame.0,
                                    recovered_frame.1,
                                    recovered_frame.2,
                                    ts,
                                ));
                                continue;
                            }
                            Err(err) => {
                                warn!("Camera #{device_index} recovery failed: {err}");
                                return;
                            }
                        }
                    }

                    let elapsed = loop_start.elapsed();
                    if elapsed < min_interval {
                        std::thread::sleep(min_interval - elapsed);
                    }
                }

                {
                    let _lock = CAMERA_LIFECYCLE_LOCK.lock();
                    let _ = camera.stop_stream();
                    drop(camera);
                }
                info!("Camera/Capture card #{device_index} stopped on stream {stream_id}");
            })?;

        match init_rx.recv_timeout(Duration::from_secs(8)) {
            Ok(Ok(())) => {
                self.workers.lock().insert(
                    stream_id,
                    ActiveCameraWorker {
                        stop_flag,
                        join_handle: Some(handle),
                    },
                );
                Ok(())
            }
            Ok(Err(err)) => {
                stop_flag.store(true, Ordering::SeqCst);
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                // Camera is taking a moment to warm up; keep tracking it so user can still stop it cleanly.
                self.workers.lock().insert(
                    stream_id,
                    ActiveCameraWorker {
                        stop_flag,
                        join_handle: Some(handle),
                    },
                );
                Ok(())
            }
        }
    }

    pub fn stop_camera(&self, stream_id: u16) {
        if let Some(mut worker) = self.workers.lock().remove(&stream_id) {
            worker.stop_flag.store(true, Ordering::SeqCst);
            if let Some(handle) = worker.join_handle.take() {
                let _ = handle.join();
            }
        }
    }

    pub fn stop_all(&self) {
        let mut workers = self.workers.lock();
        for (_, mut worker) in workers.drain() {
            worker.stop_flag.store(true, Ordering::SeqCst);
            if let Some(handle) = worker.join_handle.take() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for CameraCaptureManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}

fn estimated_usb_bandwidth_weight(fmt: &CameraFormat) -> u64 {
    let pixels_per_sec =
        (fmt.width() as u64) * (fmt.height() as u64) * (fmt.frame_rate().max(1) as u64);
    match fmt.format() {
        FrameFormat::MJPEG => (pixels_per_sec / 16).max(1),
        FrameFormat::GRAY => pixels_per_sec,
        FrameFormat::NV12 => (pixels_per_sec * 3) / 2,
        FrameFormat::YUYV => pixels_per_sec * 2,
        FrameFormat::RAWBGR | FrameFormat::RAWRGB => pixels_per_sec * 3,
    }
}

fn format_family_penalty(fmt: FrameFormat) -> i64 {
    match fmt {
        FrameFormat::MJPEG => 0,
        FrameFormat::NV12 => 1,
        FrameFormat::YUYV => 2,
        FrameFormat::RAWBGR | FrameFormat::RAWRGB => 3,
        FrameFormat::GRAY => 4,
    }
}

fn score_candidate_for_tier(
    fmt: &CameraFormat,
    max_w: u32,
    max_h: u32,
    target_fps: u32,
    require_mjpeg: bool,
) -> Option<i64> {
    if fmt.width() == 0 || fmt.height() == 0 {
        return None;
    }
    if require_mjpeg && fmt.format() != FrameFormat::MJPEG {
        return None;
    }
    if fmt.width() > max_w || fmt.height() > max_h {
        return None;
    }
    let family = format_family_penalty(fmt.format()) * 1_000_000;
    let res_gap = ((max_w - fmt.width()) + (max_h - fmt.height())) as i64 * 250;
    let fps = fmt.frame_rate().max(1);
    let fps_penalty = if fps < 15 {
        400_000 + (15 - fps) as i64 * 1_000
    } else if fps > target_fps + 5 {
        (fps - target_fps) as i64 * 800
    } else {
        (target_fps as i64 - fps as i64).abs() * 400
    };
    Some(family + res_gap + fps_penalty)
}

/// Builds a deduplicated, MJPEG-first, progressive USB-bandwidth fallback ladder from a device's
/// native compatible formats so two or more USB devices (Capture Card + Webcam) can coexist
/// on the same USB host controller without starving isochronous bandwidth.
pub fn build_camera_format_ladder(
    formats: &[CameraFormat],
    target_w: u32,
    target_h: u32,
    target_fps: u32,
    prefer_low_bandwidth: bool,
) -> Vec<CameraFormat> {
    let mut unique: Vec<CameraFormat> = Vec::new();
    for &f in formats {
        if f.width() == 0 || f.height() == 0 {
            continue;
        }
        if !unique.iter().any(|u| {
            u.width() == f.width()
                && u.height() == f.height()
                && u.format() == f.format()
                && u.frame_rate() == f.frame_rate()
        }) {
            unique.push(f);
        }
    }
    if unique.is_empty() {
        return Vec::new();
    }

    let mut ladder: Vec<CameraFormat> = Vec::new();
    let mut push_unique = |cand: CameraFormat| {
        if !ladder.iter().any(|u| {
            u.width() == cand.width()
                && u.height() == cand.height()
                && u.format() == cand.format()
                && u.frame_rate() == cand.frame_rate()
        }) {
            ladder.push(cand);
        }
    };

    let tiers: Vec<(u32, u32, u32, bool)> = if prefer_low_bandwidth {
        vec![
            (target_w, target_h, target_fps, true),
            (1280, 720, 30, true),
            (800, 600, 30, true),
            (640, 480, 30, true),
            (1280, 720, 30, false),
            (640, 480, 30, false),
            (target_w, target_h, target_fps, false),
        ]
    } else {
        vec![
            (target_w, target_h, target_fps, true),
            (1920, 1080, 60, true),
            (1280, 720, 30, true),
            (640, 480, 30, true),
            (target_w, target_h, target_fps, false),
            (1280, 720, 30, false),
            (640, 480, 30, false),
        ]
    };

    for (max_w, max_h, tier_fps, require_mjpeg) in tiers {
        if let Some(&best) = unique
            .iter()
            .filter_map(|f| {
                score_candidate_for_tier(f, max_w, max_h, tier_fps, require_mjpeg)
                    .map(|score| (score, f))
            })
            .min_by_key(|(score, _)| *score)
            .map(|(_, f)| f)
        {
            push_unique(best);
        }
    }

    // Always append the absolute lowest-bandwidth MJPEG and absolute lowest-bandwidth overall
    // format as last-resort lifelines for saturated USB 2.0 root hubs.
    if let Some(&min_mjpeg) = unique
        .iter()
        .filter(|f| f.format() == FrameFormat::MJPEG)
        .min_by_key(|f| estimated_usb_bandwidth_weight(f))
    {
        push_unique(min_mjpeg);
    }
    if let Some(&min_any) = unique
        .iter()
        .min_by_key(|f| estimated_usb_bandwidth_weight(f))
    {
        push_unique(min_any);
    }

    ladder
}

fn probe_ranked_camera_formats(
    device_index: u32,
    target_w: u32,
    target_h: u32,
    target_fps: u32,
    prefer_low_bandwidth: bool,
) -> Vec<CameraFormat> {
    let _lock = CAMERA_LIFECYCLE_LOCK.lock();
    let probe_cam = Camera::new(
        CameraIndex::Index(device_index),
        RequestedFormat::new::<RgbAFormat>(RequestedFormatType::None),
    )
    .or_else(|_| {
        Camera::new(
            CameraIndex::Index(device_index),
            RequestedFormat::new::<RgbFormat>(RequestedFormatType::None),
        )
    });

    let Ok(mut cam) = probe_cam else {
        return Vec::new();
    };
    let compatible = cam.compatible_camera_formats().unwrap_or_default();
    drop(cam);

    build_camera_format_ladder(
        &compatible,
        target_w,
        target_h,
        target_fps,
        prefer_low_bandwidth,
    )
}

fn try_read_verified_frame(
    cam: &mut Camera,
    stop_flag: &AtomicBool,
) -> Result<(u32, u32, Vec<u8>)> {
    let mut last_err = String::from("nenhum quadro decodificado");
    for attempt in 0..3 {
        if stop_flag.load(Ordering::Relaxed) {
            return Err(anyhow!("captura cancelada"));
        }
        match cam.frame() {
            Ok(buffer) => {
                if let Some(decoded) = decode_camera_buffer_to_rgba(&buffer) {
                    return Ok(decoded);
                }
                last_err = format!(
                    "falha ao decodificar formato {:?}",
                    cam.camera_format().format()
                );
            }
            Err(err) => {
                last_err = err.to_string();
            }
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(35));
        }
    }
    Err(anyhow!(last_err))
}

fn open_camera_with_verified_frame(
    device_index: u32,
    ladder: &[CameraFormat],
    start_tier: usize,
    stop_flag: &AtomicBool,
) -> Result<(Camera, usize, (u32, u32, Vec<u8>))> {
    let mut last_err: Option<String> = None;

    if !ladder.is_empty() {
        let count = ladder.len();
        for offset in 0..count {
            if stop_flag.load(Ordering::Relaxed) {
                return Err(anyhow!("captura cancelada"));
            }
            let tier_idx = (start_tier + offset) % count;
            let fmt = ladder[tier_idx];

            let open_res = {
                let _lock = CAMERA_LIFECYCLE_LOCK.lock();
                Camera::new(
                    CameraIndex::Index(device_index),
                    RequestedFormat::new::<RgbAFormat>(RequestedFormatType::Exact(fmt)),
                )
                .or_else(|_| {
                    Camera::new(
                        CameraIndex::Index(device_index),
                        RequestedFormat::new::<RgbFormat>(RequestedFormatType::Exact(fmt)),
                    )
                })
                .and_then(|mut cam| {
                    cam.open_stream()?;
                    Ok(cam)
                })
            };

            match open_res {
                Ok(mut cam) => match try_read_verified_frame(&mut cam, stop_flag) {
                    Ok(frame) => return Ok((cam, tier_idx, frame)),
                    Err(err) => {
                        warn!(
                            "Camera #{device_index} format {}x{} {:?} @{}fps failed live signal test: {err}; trying next fallback",
                            fmt.width(),
                            fmt.height(),
                            fmt.format(),
                            fmt.frame_rate()
                        );
                        last_err = Some(format!(
                            "{}x{} {:?} @{}fps: {err}",
                            fmt.width(),
                            fmt.height(),
                            fmt.format(),
                            fmt.frame_rate()
                        ));
                        let _lock = CAMERA_LIFECYCLE_LOCK.lock();
                        let _ = cam.stop_stream();
                        drop(cam);
                    }
                },
                Err(err) => {
                    last_err = Some(format!(
                        "open {}x{} {:?} @{}fps: {err}",
                        fmt.width(),
                        fmt.height(),
                        fmt.format(),
                        fmt.frame_rate()
                    ));
                }
            }
        }
    }

    // Generic fallback when driver returned no compatible format list or every exact match failed
    let generic_candidates = [
        RequestedFormat::new::<RgbAFormat>(RequestedFormatType::HighestFrameRate(30)),
        RequestedFormat::new::<RgbAFormat>(RequestedFormatType::None),
        RequestedFormat::new::<RgbFormat>(RequestedFormatType::HighestFrameRate(30)),
        RequestedFormat::new::<RgbFormat>(RequestedFormatType::None),
        RequestedFormat::new::<RgbAFormat>(RequestedFormatType::AbsoluteHighestFrameRate),
    ];

    for req in generic_candidates {
        if stop_flag.load(Ordering::Relaxed) {
            return Err(anyhow!("captura cancelada"));
        }
        let open_res = {
            let _lock = CAMERA_LIFECYCLE_LOCK.lock();
            Camera::new(CameraIndex::Index(device_index), req).and_then(|mut cam| {
                cam.open_stream()?;
                Ok(cam)
            })
        };
        match open_res {
            Ok(mut cam) => match try_read_verified_frame(&mut cam, stop_flag) {
                Ok(frame) => return Ok((cam, 0, frame)),
                Err(err) => {
                    last_err = Some(format!("frame: {err}"));
                    let _lock = CAMERA_LIFECYCLE_LOCK.lock();
                    let _ = cam.stop_stream();
                    drop(cam);
                }
            },
            Err(err) => {
                last_err = Some(format!("init: {err}"));
            }
        }
    }

    Err(anyhow!(
        "Nao foi possivel abrir camera/placa #{device_index} ({})",
        last_err.unwrap_or_else(|| "sem sinal ou banda USB insuficiente".to_string())
    ))
}

fn decode_camera_buffer_to_rgba(buffer: &nokhwa::Buffer) -> Option<(u32, u32, Vec<u8>)> {
    if let Ok(decoded) = buffer.decode_image::<RgbAFormat>() {
        let (w, h) = decoded.dimensions();
        return Some((w, h, decoded.into_raw()));
    }
    if let Ok(rgb) = buffer.decode_image::<RgbFormat>() {
        let (w, h) = rgb.dimensions();
        let raw = rgb.into_raw();
        let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for px in raw.chunks_exact(3) {
            rgba.push(px[0]);
            rgba.push(px[1]);
            rgba.push(px[2]);
            rgba.push(255);
        }
        return Some((w, h, rgba));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_ladder_prefers_mjpeg_over_uncompressed_yuyv_for_multi_camera_usb() {
        let formats = vec![
            CameraFormat::new_from(1920, 1080, FrameFormat::YUYV, 60),
            CameraFormat::new_from(1920, 1080, FrameFormat::MJPEG, 60),
            CameraFormat::new_from(1280, 720, FrameFormat::YUYV, 30),
            CameraFormat::new_from(1280, 720, FrameFormat::MJPEG, 30),
            CameraFormat::new_from(640, 480, FrameFormat::MJPEG, 30),
            CameraFormat::new_from(640, 480, FrameFormat::YUYV, 30),
        ];

        let ladder_first = build_camera_format_ladder(&formats, 1920, 1080, 60, false);
        assert!(!ladder_first.is_empty());
        assert_eq!(ladder_first[0].format(), FrameFormat::MJPEG);
        assert_eq!(ladder_first[0].width(), 1920);
        assert_eq!(ladder_first[0].frame_rate(), 60);
        // Must include lower-bandwidth fallbacks after 1080p60 MJPEG
        assert!(ladder_first
            .iter()
            .any(|f| f.format() == FrameFormat::MJPEG && f.width() == 1280));
        assert!(ladder_first
            .iter()
            .any(|f| f.format() == FrameFormat::MJPEG && f.width() == 640));

        // Second camera should still prefer MJPEG and have 720p/480p MJPEG fallbacks ready
        let ladder_second = build_camera_format_ladder(&formats, 1920, 1080, 30, true);
        assert_eq!(ladder_second[0].format(), FrameFormat::MJPEG);
        assert!(ladder_second.len() >= 3);
    }

    #[test]
    fn format_ladder_falls_back_gracefully_for_yuyv_only_devices() {
        let formats = vec![
            CameraFormat::new_from(1920, 1080, FrameFormat::YUYV, 30),
            CameraFormat::new_from(1280, 720, FrameFormat::YUYV, 30),
            CameraFormat::new_from(640, 480, FrameFormat::YUYV, 30),
        ];

        let ladder = build_camera_format_ladder(&formats, 1920, 1080, 30, true);
        assert!(!ladder.is_empty());
        // When another camera is already active, YUYV-only second device tries 720p30 before 1080p30
        assert_eq!(ladder[0].width(), 1280);
        assert!(ladder.iter().any(|f| f.width() == 640));
    }
}
