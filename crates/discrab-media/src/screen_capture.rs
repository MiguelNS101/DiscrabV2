//! Screen & Window capture abstraction:
//! - Windows: Windows Graphics Capture (WGC) via `windows-capture` (high-FPS, GPU-accelerated,
//!   supports both specific monitors and individual game/app HWNDs).
//! - Linux: Trait-ready stub prepared for PipeWire / XDG Desktop Portal.

use crate::types::RawVideoFrame;
use anyhow::Result;
use crossbeam_channel::Sender;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct DisplayDescriptor {
    pub index: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTarget {
    PrimaryMonitor,
    MonitorIndex(usize),
    WindowHwnd(isize),
}

#[derive(Debug, Clone)]
pub struct ScreenCaptureConfig {
    pub target: CaptureTarget,
    pub target_fps: u32,
    pub capture_cursor: bool,
}

impl Default for ScreenCaptureConfig {
    fn default() -> Self {
        Self {
            target: CaptureTarget::PrimaryMonitor,
            target_fps: 60,
            capture_cursor: true,
        }
    }
}

/// Active screen capture handle. Stops capture cleanly when dropped or `stop()` is called.
pub struct ScreenCaptureSession {
    stop_flag: Arc<AtomicBool>,
    #[cfg(windows)]
    _drop_hook: Option<Box<dyn FnOnce() + Send>>,
}

impl ScreenCaptureSession {
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        if let Some(hook) = self._drop_hook.take() {
            hook();
        }
    }
}

impl Drop for ScreenCaptureSession {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Platform-agnostic screen & window capture backend trait.
pub trait ScreenCaptureBackend: Send + Sync {
    fn enumerate_displays(&self) -> Result<Vec<DisplayDescriptor>>;
    fn start_capture(
        &self,
        config: ScreenCaptureConfig,
        frame_tx: Sender<RawVideoFrame>,
    ) -> Result<ScreenCaptureSession>;
}

pub fn create_screen_capture_backend() -> Box<dyn ScreenCaptureBackend> {
    #[cfg(windows)]
    {
        Box::new(windows_impl::WgcScreenCaptureBackend)
    }
    #[cfg(not(windows))]
    {
        Box::new(linux_stub::LinuxScreenCaptureStub)
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use anyhow::anyhow;
    use std::time::{Duration, Instant};
    use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
    use windows_capture::frame::Frame;
    use windows_capture::graphics_capture_api::InternalCaptureControl;
    use windows_capture::monitor::Monitor;
    use windows_capture::settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
        MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
    };
    use windows_capture::window::Window;

    pub struct WgcScreenCaptureBackend;

    #[derive(Clone)]
    struct WgcFlags {
        frame_tx: Sender<RawVideoFrame>,
        stop_flag: Arc<AtomicBool>,
        min_frame_interval: Duration,
    }

    struct WgcHandler {
        frame_tx: Sender<RawVideoFrame>,
        stop_flag: Arc<AtomicBool>,
        min_frame_interval: Duration,
        started_at: Instant,
        last_sent: Option<Instant>,
    }

    impl GraphicsCaptureApiHandler for WgcHandler {
        type Flags = WgcFlags;
        type Error = Box<dyn std::error::Error + Send + Sync>;

        fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
            Ok(Self {
                frame_tx: ctx.flags.frame_tx,
                stop_flag: ctx.flags.stop_flag,
                min_frame_interval: ctx.flags.min_frame_interval,
                started_at: Instant::now(),
                last_sent: None,
            })
        }

        fn on_frame_arrived(
            &mut self,
            frame: &mut Frame,
            capture_control: InternalCaptureControl,
        ) -> Result<(), Self::Error> {
            if self.stop_flag.load(Ordering::Relaxed) {
                capture_control.stop();
                return Ok(());
            }

            let now = Instant::now();
            if let Some(prev) = self.last_sent {
                if now.duration_since(prev) < self.min_frame_interval {
                    return Ok(());
                }
            }

            // Drop frame BEFORE mapping GPU staging buffer if encoder is still busy with the previous frame.
            // Do not advance `last_sent` on a skipped frame so the very next frame is captured immediately.
            if self.frame_tx.is_full() {
                return Ok(());
            }

            let width = frame.width();
            let height = frame.height();
            let mut buffer = frame.buffer()?;
            let raw = buffer.as_nopadding_buffer()?.to_vec();
            let timestamp_us = self.started_at.elapsed().as_micros() as u64;

            if self
                .frame_tx
                .try_send(RawVideoFrame::new(width, height, raw, timestamp_us))
                .is_ok()
            {
                self.last_sent = Some(now);
            }
            Ok(())
        }

        fn on_closed(&mut self) -> Result<(), Self::Error> {
            self.stop_flag.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    /// Starts WGC with progressive Windows 10 compatibility fallbacks:
    /// 1) Requested cursor + `DrawBorderSettings::WithoutBorder` (Windows 11 / Win10 20348+)
    /// 2) Requested cursor + `DrawBorderSettings::Default` (Windows 10 2004–22H2, builds 19041–19045)
    /// 3) `CursorCaptureSettings::Default` + `DrawBorderSettings::Default` (Windows 10 1903/1909)
    fn start_with_compat_fallback<F>(
        capture_cursor: bool,
        mut try_start: F,
    ) -> Result<Box<dyn FnOnce() + Send>>
    where
        F: FnMut(CursorCaptureSettings, DrawBorderSettings) -> Result<Box<dyn FnOnce() + Send>>,
    {
        let preferred_cursor = || {
            if capture_cursor {
                CursorCaptureSettings::WithCursor
            } else {
                CursorCaptureSettings::WithoutCursor
            }
        };

        let attempts = [
            (
                preferred_cursor(),
                DrawBorderSettings::WithoutBorder,
                "WithoutBorder",
            ),
            (
                preferred_cursor(),
                DrawBorderSettings::Default,
                "BorderDefault",
            ),
            (
                CursorCaptureSettings::Default,
                DrawBorderSettings::Default,
                "CursorAndBorderDefault",
            ),
        ];

        let mut last_err = None;
        for (idx, (cursor, border, label)) in attempts.into_iter().enumerate() {
            match try_start(cursor, border) {
                Ok(drop_hook) => {
                    if idx > 0 {
                        tracing::info!(
                            "WGC capture started with Windows compatibility fallback ({label})"
                        );
                    }
                    return Ok(drop_hook);
                }
                Err(err) => {
                    tracing::warn!("WGC start attempt ({label}) failed: {err}");
                    last_err = Some(err);
                }
            }
        }

        Err(last_err.unwrap_or_else(|| anyhow!("WGC capture start failed")))
    }

    impl ScreenCaptureBackend for WgcScreenCaptureBackend {
        fn enumerate_displays(&self) -> Result<Vec<DisplayDescriptor>> {
            let monitors = Monitor::enumerate()
                .map_err(|e| anyhow!("Falha ao enumerar monitores WGC: {e}"))?;
            let primary_name = Monitor::primary()
                .ok()
                .and_then(|m| m.name().ok())
                .unwrap_or_default();

            let mut list = Vec::with_capacity(monitors.len());
            for (idx, m) in monitors.into_iter().enumerate() {
                let name = m
                    .name()
                    .unwrap_or_else(|_| format!("Monitor {}", idx + 1));
                let width = m.width().unwrap_or(1920);
                let height = m.height().unwrap_or(1080);
                let is_primary = idx == 0 || name == primary_name;
                list.push(DisplayDescriptor {
                    index: idx,
                    name,
                    width,
                    height,
                    is_primary,
                });
            }
            Ok(list)
        }

        fn start_capture(
            &self,
            config: ScreenCaptureConfig,
            frame_tx: Sender<RawVideoFrame>,
        ) -> Result<ScreenCaptureSession> {
            let stop_flag = Arc::new(AtomicBool::new(false));
            let fps = config.target_fps.clamp(10, 144);
            // 15% headroom avoids beating against Windows DWM 60Hz vsync (16.3-16.9ms cadence).
            let min_frame_interval = Duration::from_secs_f64(0.85 / fps as f64);
            let flags = WgcFlags {
                frame_tx,
                stop_flag: stop_flag.clone(),
                min_frame_interval,
            };

            let drop_hook: Box<dyn FnOnce() + Send> = match config.target {
                CaptureTarget::PrimaryMonitor => {
                    start_with_compat_fallback(config.capture_cursor, |cursor, border| {
                        stop_flag.store(false, Ordering::SeqCst);
                        let monitor = Monitor::primary()
                            .map_err(|e| anyhow!("Monitor primario indisponivel: {e}"))?;
                        let settings = Settings::new(
                            monitor,
                            cursor,
                            border,
                            SecondaryWindowSettings::Default,
                            MinimumUpdateIntervalSettings::Default,
                            DirtyRegionSettings::Default,
                            ColorFormat::Rgba8,
                            flags.clone(),
                        );
                        let control = WgcHandler::start_free_threaded(settings)
                            .map_err(|e| anyhow!("WGC monitor start falhou: {e}"))?;
                        Ok(Box::new(move || {
                            let _ = control.stop();
                        }) as Box<dyn FnOnce() + Send>)
                    })?
                }
                CaptureTarget::MonitorIndex(idx) => {
                    start_with_compat_fallback(config.capture_cursor, |cursor, border| {
                        stop_flag.store(false, Ordering::SeqCst);
                        let monitors = Monitor::enumerate()
                            .map_err(|e| anyhow!("Falha ao listar monitores: {e}"))?;
                        let monitor = monitors
                            .into_iter()
                            .nth(idx)
                            .ok_or_else(|| anyhow!("Monitor #{idx} nao encontrado"))?;
                        let settings = Settings::new(
                            monitor,
                            cursor,
                            border,
                            SecondaryWindowSettings::Default,
                            MinimumUpdateIntervalSettings::Default,
                            DirtyRegionSettings::Default,
                            ColorFormat::Rgba8,
                            flags.clone(),
                        );
                        let control = WgcHandler::start_free_threaded(settings)
                            .map_err(|e| anyhow!("WGC monitor start falhou: {e}"))?;
                        Ok(Box::new(move || {
                            let _ = control.stop();
                        }) as Box<dyn FnOnce() + Send>)
                    })?
                }
                CaptureTarget::WindowHwnd(hwnd) => {
                    start_with_compat_fallback(config.capture_cursor, |cursor, border| {
                        stop_flag.store(false, Ordering::SeqCst);
                        let window = Window::from_raw_hwnd(hwnd as *mut std::ffi::c_void);
                        let settings = Settings::new(
                            window,
                            cursor,
                            border,
                            SecondaryWindowSettings::Default,
                            MinimumUpdateIntervalSettings::Default,
                            DirtyRegionSettings::Default,
                            ColorFormat::Rgba8,
                            flags.clone(),
                        );
                        let control = WgcHandler::start_free_threaded(settings)
                            .map_err(|e| anyhow!("WGC janela start falhou: {e}"))?;
                        Ok(Box::new(move || {
                            let _ = control.stop();
                        }) as Box<dyn FnOnce() + Send>)
                    })?
                }
            };

            Ok(ScreenCaptureSession {
                stop_flag,
                _drop_hook: Some(drop_hook),
            })
        }
    }
}

#[cfg(not(windows))]
mod linux_stub {
    use super::*;

    pub struct LinuxScreenCaptureStub;

    impl ScreenCaptureBackend for LinuxScreenCaptureStub {
        fn enumerate_displays(&self) -> Result<Vec<DisplayDescriptor>> {
            Ok(vec![DisplayDescriptor {
                index: 0,
                name: "Display Primario (Linux PipeWire pendente)".into(),
                width: 1920,
                height: 1080,
                is_primary: true,
            }])
        }

        fn start_capture(
            &self,
            _config: ScreenCaptureConfig,
            _frame_tx: Sender<RawVideoFrame>,
        ) -> Result<ScreenCaptureSession> {
            anyhow::bail!(
                "Captura de tela Linux (PipeWire/XDG Portal) sera conectada na fase Linux do DisCrab V2."
            )
        }
    }
}
