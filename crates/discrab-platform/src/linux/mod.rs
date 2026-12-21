//! Implementação Linux das traits de plataforma do DisCrab V2.
//! Garante compilação limpa, leitura real de RAM via `/proc/self/statm`, abertura de navegador
//! via `xdg-open` e pontos de encaixe prontos para PipeWire + XDG Desktop Portal.

use crate::{
    AntiBlackScreenBackend, OverlayHotkeyBackend, OverlayHotkeyTrigger, PcmAudioPacket,
    PlatformServices, ProcessAudioBackend,
};
use discrab_core::types::{
    OverlayBackdropSnapshot, OverlayHotkey, WindowCategory, WindowItem,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use tokio::sync::{broadcast, mpsc};

#[derive(Debug, Default)]
pub struct LinuxPlatformServices;

impl PlatformServices for LinuxPlatformServices {
    fn platform_name(&self) -> &'static str {
        "linux"
    }

    fn enumerate_windows(&self) -> Vec<WindowItem> {
        vec![
            WindowItem {
                hwnd: 1,
                pid: std::process::id(),
                title: "Desktop Principal (PipeWire / XDG Portal)".to_string(),
                process_name: "wayland-session".to_string(),
                category: WindowCategory::Other,
            },
        ]
    }

    fn get_foreground_window(&self) -> Option<WindowItem> {
        self.enumerate_windows().into_iter().next()
    }

    fn capture_overlay_backdrop(
        &self,
        _reference_hwnd: Option<isize>,
    ) -> Option<OverlayBackdropSnapshot> {
        None
    }

    fn style_overlay_window(
        &self,
        _window_title: &str,
        _reference_hwnd: Option<isize>,
        _monitor_rect: Option<[i32; 4]>,
    ) {
    }

    fn get_process_memory_mb(&self) -> f64 {
        if let Ok(statm) = std::fs::read_to_string("/proc/self/statm") {
            if let Some(rss_pages) = statm.split_whitespace().nth(1).and_then(|s| s.parse::<u64>().ok()) {
                let bytes = rss_pages * 4096;
                let mb = (bytes as f64) / (1024.0 * 1024.0);
                return (mb * 10.0).round() / 10.0;
            }
        }
        24.0
    }

    fn optimize_for_fullscreen_streaming(&self) {}

    fn launch_streaming_browser(&self, url: Option<&str>) -> Result<String, String> {
        let target = url.unwrap_or("https://www.crunchyroll.com");
        std::process::Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map_err(|e| format!("Falha ao abrir navegador via xdg-open: {e}"))?;
        Ok("Navegador do Sistema (Linux)".to_string())
    }

    fn register_url_protocol(&self) {}
    fn setup_job_object(&self) {}
    fn disable_job_kill_on_close(&self) {}
}

pub struct LinuxProcessAudioStub {
    running: AtomicBool,
    pid: Mutex<Option<u32>>,
    tx: broadcast::Sender<PcmAudioPacket>,
}

impl Default for LinuxProcessAudioStub {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxProcessAudioStub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(64);
        Self {
            running: AtomicBool::new(false),
            pid: Mutex::new(None),
            tx,
        }
    }
}

impl ProcessAudioBackend for LinuxProcessAudioStub {
    fn subscribe(&self) -> broadcast::Receiver<PcmAudioPacket> {
        self.tx.subscribe()
    }

    fn start(&self, pid: u32) -> Result<(), String> {
        self.running.store(true, Ordering::SeqCst);
        *self.pid.lock().unwrap() = Some(pid);
        Ok(())
    }

    fn start_multiple(&self, pids: Vec<u32>) -> Result<(), String> {
        self.start(pids.first().copied().unwrap_or(0))
    }

    fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        *self.pid.lock().unwrap() = None;
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    fn current_pid(&self) -> Option<u32> {
        *self.pid.lock().unwrap()
    }
}

#[derive(Default)]
pub struct LinuxAntiBlackScreenStub {
    enabled: AtomicBool,
}

impl LinuxAntiBlackScreenStub {
    pub fn new() -> Self {
        Self::default()
    }
}

impl AntiBlackScreenBackend for LinuxAntiBlackScreenStub {
    fn set_mode(&self, active: bool, _target_hwnd: isize) {
        self.enabled.store(active, Ordering::SeqCst);
    }

    fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
pub struct LinuxOverlayHotkeyStub;

impl LinuxOverlayHotkeyStub {
    pub fn spawn(
        _initial_hotkey: OverlayHotkey,
        _trigger_tx: mpsc::UnboundedSender<OverlayHotkeyTrigger>,
    ) -> Self {
        Self
    }
}

impl OverlayHotkeyBackend for LinuxOverlayHotkeyStub {
    fn set_hotkey(&self, _hotkey: OverlayHotkey) {}
    fn stop(&self) {}
}
