//! Listener global de combinação de teclas (RegisterHotKey Win32) com 0% de uso de CPU em repouso.
//! Quando o atalho é pressionado em cima de qualquer jogo/janela, captura imediatamente a janela
//! em primeiro plano (`GetForegroundWindow`) ANTES de abrir o Overlay.

use crate::{OverlayHotkeyBackend, OverlayHotkeyTrigger};
use crate::windows::window_manager::{
    capture_blurred_monitor_backdrop, get_foreground_window_info,
};
use discrab_core::types::OverlayHotkey;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tracing::{info, warn};

const HOTKEY_ID: i32 = 0x4443; // "DC"
const WM_REBIND_HOTKEY: u32 = 0x8001; // WM_APP + 1

pub struct WindowsOverlayHotkeyListener {
    desired_hotkey: Arc<Mutex<OverlayHotkey>>,
    thread_id: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
}

impl WindowsOverlayHotkeyListener {
    pub fn spawn(
        initial_hotkey: OverlayHotkey,
        trigger_tx: mpsc::UnboundedSender<OverlayHotkeyTrigger>,
    ) -> Self {
        let desired_hotkey = Arc::new(Mutex::new(initial_hotkey));
        let thread_id = Arc::new(AtomicU32::new(0));
        let running = Arc::new(AtomicBool::new(true));

        let hk_ref = desired_hotkey.clone();
        let tid_ref = thread_id.clone();
        let run_ref = running.clone();

        let _ = std::thread::Builder::new()
            .name("discrab-overlay-hotkey".into())
            .spawn(move || {
                run_hotkey_loop(hk_ref, tid_ref, run_ref, trigger_tx);
            });

        Self {
            desired_hotkey,
            thread_id,
            running,
        }
    }
}

impl OverlayHotkeyBackend for WindowsOverlayHotkeyListener {
    fn set_hotkey(&self, hotkey: OverlayHotkey) {
        if let Ok(mut guard) = self.desired_hotkey.lock() {
            *guard = hotkey;
        }
        let tid = self.thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                use windows::Win32::Foundation::{LPARAM, WPARAM};
                use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;
                let _ = PostThreadMessageW(tid, WM_REBIND_HOTKEY, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        let tid = self.thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                use windows::Win32::Foundation::{LPARAM, WPARAM};
                use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

impl Drop for WindowsOverlayHotkeyListener {
    fn drop(&mut self) {
        self.stop();
    }
}

fn register_combo(hotkey: OverlayHotkey) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
        MOD_SHIFT,
    };

    let (alt, ctrl, shift, vk) = hotkey.win32_key_spec();
    let mut mods = MOD_NOREPEAT.0;
    if alt {
        mods |= MOD_ALT.0;
    }
    if ctrl {
        mods |= MOD_CONTROL.0;
    }
    if shift {
        mods |= MOD_SHIFT.0;
    }

    unsafe {
        let _ = UnregisterHotKey(HWND(std::ptr::null_mut()), HOTKEY_ID);
        match RegisterHotKey(
            HWND(std::ptr::null_mut()),
            HOTKEY_ID,
            HOT_KEY_MODIFIERS(mods),
            vk,
        ) {
            Ok(()) => {
                info!("[Overlay] Atalho global registrado: {}", hotkey.label());
                true
            }
            Err(err) => {
                warn!(
                    "[Overlay] Falha ao registrar atalho global {}: {err}",
                    hotkey.label()
                );
                false
            }
        }
    }
}

fn run_hotkey_loop(
    desired_hotkey: Arc<Mutex<OverlayHotkey>>,
    thread_id: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
    trigger_tx: mpsc::UnboundedSender<OverlayHotkeyTrigger>,
) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, PeekMessageW, MSG, PM_NOREMOVE, WM_HOTKEY,
    };

    unsafe {
        // Garante criação imediata da fila de mensagens da thread antes de expor o thread_id
        let mut init_msg = MSG::default();
        let _ = PeekMessageW(
            &mut init_msg,
            HWND(std::ptr::null_mut()),
            0,
            0,
            PM_NOREMOVE,
        );
        thread_id.store(GetCurrentThreadId(), Ordering::SeqCst);

        let initial = desired_hotkey
            .lock()
            .map(|g| *g)
            .unwrap_or(OverlayHotkey::AltShiftD);
        register_combo(initial);

        let mut msg = MSG::default();
        while running.load(Ordering::SeqCst) {
            let res = GetMessageW(&mut msg, HWND(std::ptr::null_mut()), 0, 0);
            if res.0 <= 0 {
                break;
            }
            if msg.message == WM_HOTKEY && msg.wParam.0 == HOTKEY_ID as usize {
                // Captura a janela em primeiro plano e o snapshot borrado do monitor ANTES de abrir o Overlay
                let foreground_window = get_foreground_window_info();
                let ref_hwnd = foreground_window.as_ref().map(|w| w.hwnd);
                let backdrop = capture_blurred_monitor_backdrop(ref_hwnd);
                let _ = trigger_tx.send(OverlayHotkeyTrigger {
                    foreground_window,
                    backdrop,
                });
            } else if msg.message == WM_REBIND_HOTKEY {
                if let Ok(next) = desired_hotkey.lock().map(|g| *g) {
                    register_combo(next);
                }
            }
        }

        let _ = UnregisterHotKey(HWND(std::ptr::null_mut()), HOTKEY_ID);
    }
}
