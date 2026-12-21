//! Camada de abstração de Sistema Operacional do DisCrab V2.
//! Implementação completa para Windows 10/11 (WASAPI Process Loopback, Win32 EnumWindows,
//! DWM Anti-Tela Preta, EcoQoS/Job Objects, Protocolo discrab://, Auto-Updater)
//! com traits limpas preparadas para backends Linux (PipeWire/XDG Portal).

pub mod single_instance;
pub mod updater;

#[cfg(windows)]
pub mod windows;

#[cfg(not(windows))]
pub mod linux;

use discrab_core::types::{OverlayBackdropSnapshot, WindowItem};
use tokio::sync::broadcast;

/// Sentinel PID: captura todo o sistema excluindo automaticamente a árvore de processos do Discord.
pub const SYSTEM_AUDIO_EXCLUDE_DISCORD_PID: u32 = 0;
/// Sentinel PID: captura todo o sistema incluindo o Discord (excluindo apenas o próprio DisCrab para evitar eco).
pub const SYSTEM_AUDIO_INCLUDE_ALL_PID: u32 = u32::MAX;

/// Pacote de áudio PCM capturado via loopback de processo (WASAPI no Windows / PipeWire no Linux).
#[derive(Debug, Clone)]
pub struct PcmAudioPacket {
    pub pid: u32,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub pcm_data: Vec<u8>,
}

/// Trait multiplataforma para captura de áudio isolado por processo.
pub trait ProcessAudioBackend: Send + Sync {
    fn subscribe(&self) -> broadcast::Receiver<PcmAudioPacket>;
    fn start(&self, pid: u32) -> Result<(), String>;
    fn start_multiple(&self, pids: Vec<u32>) -> Result<(), String>;
    fn stop(&self);
    fn is_running(&self) -> bool;
    fn current_pid(&self) -> Option<u32>;
}

/// Trait multiplataforma para proteção Anti-Tela Preta em vídeo/jogos tela cheia.
pub trait AntiBlackScreenBackend: Send + Sync {
    fn set_mode(&self, active: bool, target_hwnd: isize);
    fn is_enabled(&self) -> bool;
}

/// Evento disparado pela hotkey global do Overlay já carregando a janela em primeiro plano e o fundo borrado.
#[derive(Debug, Clone)]
pub struct OverlayHotkeyTrigger {
    pub foreground_window: Option<WindowItem>,
    pub backdrop: Option<OverlayBackdropSnapshot>,
}

/// Trait multiplataforma para escuta global da combinação de teclas do Modo Overlay.
pub trait OverlayHotkeyBackend: Send + Sync {
    fn set_hotkey(&self, hotkey: discrab_core::types::OverlayHotkey);
    fn stop(&self);
}

/// Trait multiplataforma para serviços do sistema operacional (janelas, memória, otimizações).
pub trait PlatformServices: Send + Sync {
    fn platform_name(&self) -> &'static str;
    fn enumerate_windows(&self) -> Vec<WindowItem>;
    fn get_foreground_window(&self) -> Option<WindowItem>;
    fn capture_overlay_backdrop(
        &self,
        reference_hwnd: Option<isize>,
    ) -> Option<OverlayBackdropSnapshot>;
    fn style_overlay_window(
        &self,
        window_title: &str,
        reference_hwnd: Option<isize>,
        monitor_rect: Option<[i32; 4]>,
    );
    fn get_process_memory_mb(&self) -> f64;
    fn optimize_for_fullscreen_streaming(&self);
    fn launch_streaming_browser(&self, url: Option<&str>) -> Result<String, String>;
    fn register_url_protocol(&self);
    fn setup_job_object(&self);
    fn disable_job_kill_on_close(&self);
}

#[cfg(windows)]
pub type NativeProcessAudio = windows::wasapi_loopback::ProcessAudioCapturer;
#[cfg(not(windows))]
pub type NativeProcessAudio = linux::LinuxProcessAudioStub;

#[cfg(windows)]
pub type NativeAntiBlackScreen = windows::window_manager::AntiBlackScreenKeeper;
#[cfg(not(windows))]
pub type NativeAntiBlackScreen = linux::LinuxAntiBlackScreenStub;

#[cfg(windows)]
pub type NativeOverlayHotkeyListener = windows::overlay_hotkey::WindowsOverlayHotkeyListener;
#[cfg(not(windows))]
pub type NativeOverlayHotkeyListener = linux::LinuxOverlayHotkeyStub;

#[cfg(windows)]
pub type NativePlatformServices = windows::WindowsPlatformServices;
#[cfg(not(windows))]
pub type NativePlatformServices = linux::LinuxPlatformServices;

pub fn create_platform_services() -> NativePlatformServices {
    NativePlatformServices::default()
}
