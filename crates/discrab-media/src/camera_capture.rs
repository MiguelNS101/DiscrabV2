//! Multi-source Webcam & USB HDMI Capture Card manager powered by `nokhwa` (Media Foundation on Windows).

use crate::types::RawVideoFrame;
use anyhow::{anyhow, Result};
use crossbeam_channel::Sender;
use nokhwa::pixel_format::{RgbAFormat, RgbFormat};
use nokhwa::utils::{ApiBackend, CameraIndex, RequestedFormat, RequestedFormatType};
use nokhwa::{query, Camera};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tracing::{info, warn};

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
        let cameras = query(ApiBackend::Auto)
            .map_err(|e| anyhow!("Falha ao consultar cameras/placas de captura: {e}"))?;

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
        target_fps: u32,
        frame_tx: Sender<RawVideoFrame>,
    ) -> Result<()> {
        self.stop_camera(stream_id);

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = stop_flag.clone();
        let fps = target_fps.clamp(15, 60);
        let (init_tx, init_rx) = crossbeam_channel::bounded::<Result<()>>(1);

        let handle = std::thread::Builder::new()
            .name(format!("discrab-cam-{stream_id}"))
            .spawn(move || {
                let mut camera = match open_camera_with_fallbacks(device_index) {
                    Ok(c) => {
                        let _ = init_tx.send(Ok(()));
                        c
                    }
                    Err(err) => {
                        warn!("Camera #{device_index} failed to initialize: {err}");
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };

                info!("Camera/Capture card #{device_index} started on stream {stream_id}");
                let started_at = Instant::now();
                let min_interval = Duration::from_secs_f64(1.0 / fps as f64);

                while !stop_clone.load(Ordering::Relaxed) {
                    let loop_start = Instant::now();
                    match camera.frame() {
                        Ok(buffer) => {
                            if frame_tx.is_full() {
                                continue;
                            }
                            if let Some((w, h, rgba)) = decode_camera_buffer_to_rgba(&buffer) {
                                let ts = started_at.elapsed().as_micros() as u64;
                                let _ = frame_tx.try_send(RawVideoFrame::new(w, h, rgba, ts));
                            }
                        }
                        Err(err) => {
                            warn!("Camera #{device_index} frame read error: {err}");
                            std::thread::sleep(Duration::from_millis(40));
                        }
                    }

                    let elapsed = loop_start.elapsed();
                    if elapsed < min_interval {
                        std::thread::sleep(min_interval - elapsed);
                    }
                }

                let _ = camera.stop_stream();
                info!("Camera/Capture card #{device_index} stopped on stream {stream_id}");
            })?;

        match init_rx.recv_timeout(Duration::from_secs(5)) {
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

fn open_camera_with_fallbacks(device_index: u32) -> Result<Camera> {
    let candidates = [
        RequestedFormat::new::<RgbAFormat>(RequestedFormatType::AbsoluteHighestFrameRate),
        RequestedFormat::new::<RgbAFormat>(RequestedFormatType::AbsoluteHighestResolution),
        RequestedFormat::new::<RgbAFormat>(RequestedFormatType::None),
        RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate),
        RequestedFormat::new::<RgbFormat>(RequestedFormatType::None),
    ];

    let mut last_err: Option<String> = None;
    for fmt in candidates {
        match Camera::new(CameraIndex::Index(device_index), fmt) {
            Ok(mut cam) => match cam.open_stream() {
                Ok(()) => return Ok(cam),
                Err(err) => {
                    last_err = Some(format!("open_stream: {err}"));
                }
            },
            Err(err) => {
                last_err = Some(format!("init: {err}"));
            }
        }
    }

    Err(anyhow!(
        "Nao foi possivel abrir camera/placa #{device_index} ({})",
        last_err.unwrap_or_else(|| "formato incompativel".to_string())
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

