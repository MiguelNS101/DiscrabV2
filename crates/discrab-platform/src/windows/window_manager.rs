//! Gerenciador Win32 do DisCrab V2:
//! - Enumeração de janelas abertas com categorização automática
//! - Motor Anti-Tela Preta de 2ª Geração (pino DWM invisível 2x2px sem mexer no mouse)
//! - Otimização EcoQoS + timer 1ms para 60 FPS em background sem roubar prioridade do jogo
//! - Job Object com `disable_job_kill_on_close()` para o auto-atualizador
//! - Registro automático do protocolo `discrab://` no HKCU (sem exigir Admin)
//! - Lançador de navegador dedicado com flags anti-DRM MPO para Crunchyroll, Disney+, Netflix e Prime Video

use crate::AntiBlackScreenBackend;
use discrab_core::types::{WindowCategory, WindowItem};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;

static JOB_HANDLE: AtomicIsize = AtomicIsize::new(0);

pub fn enumerate_windows() -> Vec<WindowItem> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows::Win32::System::ProcessStatus::GetProcessImageFileNameW;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowLongW, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsWindowVisible, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
    };

    let mut windows_list: Vec<WindowItem> = Vec::new();

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let list = &mut *(lparam.0 as *mut Vec<WindowItem>);

        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }

        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        if (ex_style & (WS_EX_TOOLWINDOW.0 as i32)) != 0 {
            return BOOL(1);
        }

        let mut cloaked: u32 = 0;
        let hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        );
        if hr.is_ok() && cloaked != 0 {
            return BOOL(1);
        }

        let len = GetWindowTextLengthW(hwnd);
        if len == 0 {
            return BOOL(1);
        }

        let mut title_buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut title_buf);
        if copied == 0 {
            return BOOL(1);
        }

        let title = String::from_utf16_lossy(&title_buf[..copied as usize])
            .trim()
            .to_string();

        if title.is_empty()
            || title == "Program Manager"
            || title == "Settings"
            || title == "Windows Input Experience"
        {
            return BOOL(1);
        }

        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return BOOL(1);
        }

        let mut process_name = "desconhecido.exe".to_string();
        if let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut name_buf = vec![0u16; 512];
            let nlen = GetProcessImageFileNameW(handle, &mut name_buf);
            let _ = CloseHandle(handle);
            if nlen > 0 {
                let full_path = OsString::from_wide(&name_buf[..nlen as usize]);
                if let Some(path_str) = full_path.to_str() {
                    if let Some(filename) = path_str.split('\\').last() {
                        process_name = filename.to_string();
                    }
                }
            }
        }

        let category = WindowCategory::classify(&process_name, &title);
        list.push(WindowItem {
            hwnd: hwnd.0 as isize,
            pid,
            title,
            process_name,
            category,
        });

        BOOL(1)
    }

    unsafe {
        let ptr = &mut windows_list as *mut Vec<WindowItem>;
        let _ = EnumWindows(Some(enum_proc), LPARAM(ptr as isize));
    }

    windows_list.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    windows_list
}

/// Captura os metadados da janela atualmente em primeiro plano (ignorando o próprio DisCrab e janelas do shell).
pub fn get_foreground_window_info() -> Option<WindowItem> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::ProcessStatus::GetProcessImageFileNameW;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
        IsWindowVisible,
    };

    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() || !IsWindowVisible(hwnd).as_bool() {
            return None;
        }

        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }

        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return None;
        }
        let mut title_buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut title_buf);
        if copied == 0 {
            return None;
        }
        let title = String::from_utf16_lossy(&title_buf[..copied as usize])
            .trim()
            .to_string();
        if title.is_empty()
            || title == "Program Manager"
            || title == "Task Switching"
            || title == "Windows Input Experience"
        {
            return None;
        }

        let mut process_name = "aplicativo.exe".to_string();
        if let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut name_buf = vec![0u16; 512];
            let nlen = GetProcessImageFileNameW(handle, &mut name_buf);
            let _ = CloseHandle(handle);
            if nlen > 0 {
                let full_path = OsString::from_wide(&name_buf[..nlen as usize]);
                if let Some(path_str) = full_path.to_str() {
                    if let Some(filename) = path_str.split('\\').last() {
                        process_name = filename.to_string();
                    }
                }
            }
        }

        let category = WindowCategory::classify(&process_name, &title);
        Some(WindowItem {
            hwnd: hwnd.0 as isize,
            pid,
            title,
            process_name,
            category,
        })
    }
}

pub fn get_process_memory_mb() -> f64 {
    use windows::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    unsafe {
        if K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
        .as_bool()
        {
            let mb = (counters.WorkingSetSize as f64) / (1024.0 * 1024.0);
            return (mb * 10.0).round() / 10.0;
        }
    }
    28.0
}

pub fn optimize_process_for_fullscreen_streaming() {
    use windows::Win32::System::Threading::{
        GetCurrentProcess, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
        NORMAL_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    };

    // Disable only EcoQoS execution throttling so Windows doesn't park our encoder onto slow E-cores,
    // without touching global timer resolution (`timeBeginPeriod`) or preempting active game threads.
    unsafe {
        let proc = GetCurrentProcess();
        let _ = SetPriorityClass(proc, NORMAL_PRIORITY_CLASS);

        let power_state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        let _ = SetProcessInformation(
            proc,
            ProcessPowerThrottling,
            &power_state as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
}

pub fn heal_layered_browser_windows() {
    use windows::Win32::Foundation::{COLORREF, HWND};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, IsWindow, SetLayeredWindowAttributes, SetWindowLongW, SetWindowPos,
        GWL_EXSTYLE, LWA_ALPHA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, WS_EX_LAYERED,
    };

    for w in &enumerate_windows() {
        if w.category == WindowCategory::Browser {
            unsafe {
                let hwnd = HWND(w.hwnd as *mut _);
                if IsWindow(hwnd).as_bool() {
                    let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                    if (ex_style & WS_EX_LAYERED.0) != 0 {
                        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
                        let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, (ex_style & !WS_EX_LAYERED.0) as i32);
                        let _ = SetWindowPos(
                            hwnd,
                            HWND(std::ptr::null_mut()),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                        );
                    }
                }
            }
        }
    }
}

pub fn assign_to_job_object() {
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    // DisCrab V2 is a single pure-Rust binary with zero daemon child processes (no cloudflared.exe).
    // Never set JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE here so spawned self-updater helpers and
    // Anti-DRM browser windows always survive cleanly when DisCrab V2 exits.
    unsafe {
        if let Ok(job) = CreateJobObjectW(None, None) {
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_BREAKAWAY_OK | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .is_ok()
                && AssignProcessToJobObject(job, GetCurrentProcess()).is_ok()
            {
                JOB_HANDLE.store(job.0 as isize, Ordering::SeqCst);
            }
        }
    }
}

pub fn disable_job_kill_on_close() {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
    };

    let raw = JOB_HANDLE.load(Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let job = HANDLE(raw as *mut std::ffi::c_void);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_BREAKAWAY_OK | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
            let _ = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
        }
    }
}

pub fn register_url_protocol_windows() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    if let Ok(exe_path) = std::env::current_exe() {
        let exe_str = exe_path.to_string_lossy().to_string();
        let command_val = format!("\"{}\" \"%1\"", exe_str);

        for scheme in ["discrab", "streamcompanion"] {
            let base = format!("HKCU\\Software\\Classes\\{}", scheme);
            let _ = std::process::Command::new("reg")
                .args(["add", &base, "/ve", "/d", "URL:DisCrab V2 Protocol", "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
            let _ = std::process::Command::new("reg")
                .args(["add", &base, "/v", "URL Protocol", "/d", "", "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
            let cmd_key = format!("{}\\shell\\open\\command", base);
            let _ = std::process::Command::new("reg")
                .args(["add", &cmd_key, "/ve", "/d", &command_val, "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
    }
}

pub struct AntiBlackScreenKeeper {
    enabled: Arc<AtomicBool>,
    target_hwnd: Arc<AtomicIsize>,
}

impl Default for AntiBlackScreenKeeper {
    fn default() -> Self {
        Self::new()
    }
}

impl AntiBlackScreenKeeper {
    pub fn new() -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(false)),
            target_hwnd: Arc::new(AtomicIsize::new(0)),
        }
    }
}

impl AntiBlackScreenBackend for AntiBlackScreenKeeper {
    fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    fn set_mode(&self, active: bool, specific_hwnd: isize) {
        heal_layered_browser_windows();
        self.target_hwnd.store(specific_hwnd, Ordering::SeqCst);

        let was_enabled = self.enabled.swap(active, Ordering::SeqCst);
        if !active || was_enabled {
            return;
        }

        let enabled_flag = self.enabled.clone();
        let target_hwnd_ref = self.target_hwnd.clone();

        std::thread::spawn(move || {
            use windows::Win32::Foundation::{COLORREF, HWND, RECT};
            use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, GetWindowRect, IsWindow,
                PeekMessageW, SetLayeredWindowAttributes, SetWindowPos, ShowWindow,
                TranslateMessage, HMENU, HWND_TOPMOST, LWA_ALPHA, MSG, PM_REMOVE, SWP_NOACTIVATE,
                SWP_SHOWWINDOW, SW_SHOWNOACTIVATE, WS_EX_LAYERED, WS_EX_NOACTIVATE,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
            };

            unsafe {
                let pin_hwnd = CreateWindowExW(
                    WS_EX_TOPMOST
                        | WS_EX_TRANSPARENT
                        | WS_EX_LAYERED
                        | WS_EX_TOOLWINDOW
                        | WS_EX_NOACTIVATE,
                    windows_core::w!("STATIC"),
                    windows_core::w!("DisCrabV2DwmMpoPin"),
                    WS_POPUP,
                    8,
                    8,
                    2,
                    2,
                    HWND(std::ptr::null_mut()),
                    HMENU(std::ptr::null_mut()),
                    None,
                    None,
                )
                .unwrap_or(HWND(std::ptr::null_mut()));

                if !pin_hwnd.0.is_null() {
                    let _ = SetLayeredWindowAttributes(pin_hwnd, COLORREF(0), 1, LWA_ALPHA);
                    let _ = ShowWindow(pin_hwnd, SW_SHOWNOACTIVATE);
                }

                let mut last_pin_pos: (i32, i32) = (i32::MIN, i32::MIN);
                let mut msg = MSG::default();

                while enabled_flag.load(Ordering::SeqCst) {
                    while PeekMessageW(&mut msg, HWND(std::ptr::null_mut()), 0, 0, PM_REMOVE)
                        .as_bool()
                    {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }

                    let current_target = target_hwnd_ref.load(Ordering::SeqCst);
                    let mut pin_x = 8;
                    let mut pin_y = 8;

                    if current_target != 0 {
                        let target = HWND(current_target as *mut _);
                        if IsWindow(target).as_bool() {
                            let disable_iconic: i32 = 0;
                            let _ = DwmSetWindowAttribute(
                                target,
                                DWMWINDOWATTRIBUTE(7),
                                &disable_iconic as *const _ as *const _,
                                std::mem::size_of::<i32>() as u32,
                            );
                            let mut rect = RECT::default();
                            if GetWindowRect(target, &mut rect).is_ok()
                                && rect.right > rect.left + 20
                                && rect.bottom > rect.top + 20
                            {
                                pin_x = rect.right - 6;
                                pin_y = rect.bottom - 6;
                            }
                        }
                    }

                    // Only touch SetWindowPos when target window actually moved — never hammer DwmFlush/TOPMOST.
                    if !pin_hwnd.0.is_null()
                        && IsWindow(pin_hwnd).as_bool()
                        && (pin_x, pin_y) != last_pin_pos
                    {
                        last_pin_pos = (pin_x, pin_y);
                        let _ = SetWindowPos(
                            pin_hwnd,
                            HWND_TOPMOST,
                            pin_x,
                            pin_y,
                            2,
                            2,
                            SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        );
                    }

                    for _ in 0..10 {
                        if !enabled_flag.load(Ordering::SeqCst) {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                }

                if !pin_hwnd.0.is_null() && IsWindow(pin_hwnd).as_bool() {
                    let _ = DestroyWindow(pin_hwnd);
                }
            }
        });
    }
}

pub fn launch_browser_with_streaming_flags(target_url: Option<String>) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;

    heal_layered_browser_windows();

    let url = target_url
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "https://www.crunchyroll.com".to_string());

    let local_app_data = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| "C:\\Temp".to_string());
    let prog_files = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".to_string());
    let prog_files_x86 =
        std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| "C:\\Program Files (x86)".to_string());

    let candidates: Vec<(&str, PathBuf)> = vec![
        ("Google Chrome", PathBuf::from(&prog_files).join("Google\\Chrome\\Application\\chrome.exe")),
        ("Google Chrome", PathBuf::from(&prog_files_x86).join("Google\\Chrome\\Application\\chrome.exe")),
        ("Google Chrome", PathBuf::from(&local_app_data).join("Google\\Chrome\\Application\\chrome.exe")),
        ("Brave", PathBuf::from(&prog_files).join("BraveSoftware\\Brave-Browser\\Application\\brave.exe")),
        ("Brave", PathBuf::from(&prog_files_x86).join("BraveSoftware\\Brave-Browser\\Application\\brave.exe")),
        ("Microsoft Edge", PathBuf::from(&prog_files_x86).join("Microsoft\\Edge\\Application\\msedge.exe")),
        ("Microsoft Edge", PathBuf::from(&prog_files).join("Microsoft\\Edge\\Application\\msedge.exe")),
        ("Opera GX", PathBuf::from(&local_app_data).join("Programs\\Opera GX\\opera.exe")),
        ("Opera", PathBuf::from(&local_app_data).join("Programs\\Opera\\opera.exe")),
        ("Vivaldi", PathBuf::from(&local_app_data).join("Vivaldi\\Application\\vivaldi.exe")),
    ];

    let (browser_name, browser_exe) = candidates
        .into_iter()
        .find(|(_, p)| p.exists())
        .ok_or_else(|| "Nenhum navegador Chromium compatível encontrado.".to_string())?;

    let profile_dir = PathBuf::from(&local_app_data)
        .join("DisCrabV2")
        .join("StreamingBrowserProfile");
    let _ = std::fs::create_dir_all(&profile_dir);

    let local_state_path = profile_dir.join("Local State");
    if !local_state_path.exists() {
        let _ = std::fs::write(
            &local_state_path,
            r#"{"hardware_acceleration_mode":{"enabled":false},"background_mode":{"enabled":false}}"#,
        );
    }

    let user_data_arg = format!("--user-data-dir={}", profile_dir.to_string_lossy());
    const DETACHED_PROCESS: u32 = 0x00000008;

    std::process::Command::new(&browser_exe)
        .args([
            &user_data_arg,
            "--new-window",
            "--disable-direct-composition-video-overlays",
            "--disable-gpu-driver-bug-workarounds",
            "--disable-features=DirectCompositionVideoOverlays,UseMultiPlaneFormatForHardwareVideo,MediaFoundationClearPlayback,MediaFoundationD3D11VideoCapture,CalculateNativeWinOcclusion,UseEcoQoSForBackgroundProcess",
            "--disable-background-timer-throttling",
            "--disable-backgrounding-occluded-windows",
            "--disable-renderer-backgrounding",
            "--autoplay-policy=no-user-gesture-required",
            &url,
        ])
        .creation_flags(DETACHED_PROCESS)
        .spawn()
        .map_err(|e| format!("Falha ao abrir {}: {}", browser_name, e))?;

    Ok(browser_name.to_string())
}

fn find_own_window_by_title(target_title: &str) -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    };

    struct SearchCtx<'a> {
        pid: u32,
        title: &'a str,
        found: Option<HWND>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut SearchCtx<'_>);
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != ctx.pid {
            return BOOL(1);
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return BOOL(1);
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf);
        if copied > 0 {
            let text = String::from_utf16_lossy(&buf[..copied as usize]);
            if text == ctx.title {
                ctx.found = Some(hwnd);
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    let mut ctx = SearchCtx {
        pid: std::process::id(),
        title: target_title,
        found: None,
    };

    unsafe {
        let ptr = &mut ctx as *mut SearchCtx<'_>;
        let _ = EnumWindows(Some(enum_proc), LPARAM(ptr as isize));
    }

    ctx.found
}

/// Captura instantaneamente (<3ms) o monitor ativo via GDI, aplica Gaussian blur real em 3 passagens
/// e devolve a textura RGBA + retângulo exato do monitor para o fundo escurecido estilo Steam/Discord.
pub fn capture_blurred_monitor_backdrop(
    reference_hwnd: Option<isize>,
) -> Option<discrab_core::types::OverlayBackdropSnapshot> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
        GetMonitorInfoW, MonitorFromWindow, ReleaseDC, SelectObject, SetBrushOrgEx,
        SetStretchBltMode, StretchBlt, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HALFTONE,
        HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, SRCCOPY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsWindow};

    unsafe {
        let ref_h = match reference_hwnd.filter(|&v| v != 0) {
            Some(v) => {
                let h = HWND(v as *mut _);
                if IsWindow(h).as_bool() {
                    h
                } else {
                    GetForegroundWindow()
                }
            }
            None => GetForegroundWindow(),
        };

        let hmonitor = if !ref_h.0.is_null() {
            MonitorFromWindow(ref_h, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromWindow(HWND(std::ptr::null_mut()), MONITOR_DEFAULTTOPRIMARY)
        };

        let mut mon_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if hmonitor.0.is_null() || !GetMonitorInfoW(hmonitor, &mut mon_info).as_bool() {
            return None;
        }

        let rc = mon_info.rcMonitor;
        let mon_w = (rc.right - rc.left).max(1);
        let mon_h = (rc.bottom - rc.top).max(1);
        let monitor_rect = [rc.left, rc.top, mon_w, mon_h];

        // Downscale proporcional para ~480px de largura: desfoque suave equivalente a ~32px em 1080p em <2ms
        let dst_w = mon_w.min(480).max(64);
        let dst_h = ((dst_w as f32 * (mon_h as f32 / mon_w as f32)).round() as i32).clamp(64, 360);

        let hdc_screen = GetDC(HWND(std::ptr::null_mut()));
        if hdc_screen.0.is_null() {
            return None;
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem.0.is_null() {
            ReleaseDC(HWND(std::ptr::null_mut()), hdc_screen);
            return None;
        }
        let hdc_mem_raw = HDC(hdc_mem.0);
        let hbmp = CreateCompatibleBitmap(hdc_screen, dst_w, dst_h);
        if hbmp.0.is_null() {
            let _ = DeleteDC(hdc_mem);
            ReleaseDC(HWND(std::ptr::null_mut()), hdc_screen);
            return None;
        }

        let old_obj = SelectObject(hdc_mem_raw, HGDIOBJ(hbmp.0));
        let _ = SetStretchBltMode(hdc_mem_raw, HALFTONE);
        let _ = SetBrushOrgEx(hdc_mem_raw, 0, 0, None);
        let blt_ok = StretchBlt(
            hdc_mem_raw,
            0,
            0,
            dst_w,
            dst_h,
            hdc_screen,
            rc.left,
            rc.top,
            mon_w,
            mon_h,
            SRCCOPY,
        )
        .as_bool();

        let mut rgba = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
        let mut lines = 0;
        if blt_ok {
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: dst_w,
                    biHeight: -dst_h, // Top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: 0, // BI_RGB
                    ..Default::default()
                },
                ..Default::default()
            };
            lines = GetDIBits(
                hdc_mem_raw,
                hbmp,
                0,
                dst_h as u32,
                Some(rgba.as_mut_ptr() as *mut std::ffi::c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            );
        }

        let _ = SelectObject(hdc_mem_raw, old_obj);
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        let _ = DeleteDC(hdc_mem);
        ReleaseDC(HWND(std::ptr::null_mut()), hdc_screen);

        if lines <= 0 {
            return None;
        }

        // BGRA -> RGBA (alpha opaco; o escurecimento é aplicado no compositor wgpu)
        for px in rgba.chunks_exact_mut(4) {
            let b = px[0];
            let r = px[2];
            px[0] = r;
            px[2] = b;
            px[3] = 255;
        }

        // 3 passagens de box blur separável (raio 10) = Gaussian blur suave estilo Steam/Discord
        gaussian_box_blur_rgba(&mut rgba, dst_w as usize, dst_h as usize, 10);

        Some(discrab_core::types::OverlayBackdropSnapshot {
            width: dst_w as u32,
            height: dst_h as u32,
            rgba,
            monitor_rect,
        })
    }
}

fn gaussian_box_blur_rgba(rgba: &mut [u8], w: usize, h: usize, radius: usize) {
    if w == 0 || h == 0 || radius == 0 || rgba.len() < w * h * 4 {
        return;
    }
    let mut tmp = vec![0u8; w * h * 4];
    let diam = (radius * 2 + 1) as u32;
    let r_i = radius as isize;
    let w_i = w as isize;
    let h_i = h as isize;

    for _pass in 0..3 {
        // Horizontal pass: rgba -> tmp
        for y in 0..h {
            let row = y * w * 4;
            let mut sr: u32 = 0;
            let mut sg: u32 = 0;
            let mut sb: u32 = 0;

            for k in -r_i..=r_i {
                let cx = k.clamp(0, w_i - 1) as usize;
                let idx = row + cx * 4;
                sr += rgba[idx] as u32;
                sg += rgba[idx + 1] as u32;
                sb += rgba[idx + 2] as u32;
            }

            for x in 0..w {
                let dst = row + x * 4;
                tmp[dst] = (sr / diam) as u8;
                tmp[dst + 1] = (sg / diam) as u8;
                tmp[dst + 2] = (sb / diam) as u8;
                tmp[dst + 3] = 255;

                let out_x = (x as isize - r_i).clamp(0, w_i - 1) as usize;
                let in_x = (x as isize + r_i + 1).clamp(0, w_i - 1) as usize;
                let out_idx = row + out_x * 4;
                let in_idx = row + in_x * 4;

                sr = sr + rgba[in_idx] as u32 - rgba[out_idx] as u32;
                sg = sg + rgba[in_idx + 1] as u32 - rgba[out_idx + 1] as u32;
                sb = sb + rgba[in_idx + 2] as u32 - rgba[out_idx + 2] as u32;
            }
        }

        // Vertical pass: tmp -> rgba
        for x in 0..w {
            let mut sr: u32 = 0;
            let mut sg: u32 = 0;
            let mut sb: u32 = 0;

            for k in -r_i..=r_i {
                let cy = k.clamp(0, h_i - 1) as usize;
                let idx = (cy * w + x) * 4;
                sr += tmp[idx] as u32;
                sg += tmp[idx + 1] as u32;
                sb += tmp[idx + 2] as u32;
            }

            for y in 0..h {
                let dst = (y * w + x) * 4;
                rgba[dst] = (sr / diam) as u8;
                rgba[dst + 1] = (sg / diam) as u8;
                rgba[dst + 2] = (sb / diam) as u8;
                rgba[dst + 3] = 255;

                let out_y = (y as isize - r_i).clamp(0, h_i - 1) as usize;
                let in_y = (y as isize + r_i + 1).clamp(0, h_i - 1) as usize;
                let out_idx = (out_y * w + x) * 4;
                let in_idx = (in_y * w + x) * 4;

                sr = sr + tmp[in_idx] as u32 - tmp[out_idx] as u32;
                sg = sg + tmp[in_idx + 1] as u32 - tmp[out_idx + 1] as u32;
                sb = sb + tmp[in_idx + 2] as u32 - tmp[out_idx + 2] as u32;
            }
        }
    }
}

/// Configura o Overlay como uma camada HUD real do SO (sem ícone na barra de tarefas, sem Alt+Tab,
/// sem animação de janela abrindo do Windows) cobrindo 100% do monitor ativo com foco imediato.
pub fn apply_overlay_blur_and_center(
    window_title: &str,
    reference_hwnd: Option<isize>,
    monitor_rect: Option<[i32; 4]>,
) {
    let title = window_title.to_string();
    std::thread::Builder::new()
        .name("discrab-overlay-style".into())
        .spawn(move || {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::Graphics::Dwm::{
                DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWINDOWATTRIBUTE,
            };
            use windows::Win32::Graphics::Gdi::{
                GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
                MONITOR_DEFAULTTOPRIMARY,
            };
            use windows::Win32::UI::Controls::MARGINS;
            use windows::Win32::UI::WindowsAndMessaging::{
                GetWindowLongW, IsWindow, SetForegroundWindow, SetWindowLongW, SetWindowPos,
                GWL_EXSTYLE, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_SHOWWINDOW, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST,
            };

            let mut target_hwnd = None;
            for _ in 0..30 {
                if let Some(h) = find_own_window_by_title(&title) {
                    target_hwnd = Some(h);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(12));
            }

            let Some(hwnd) = target_hwnd else {
                return;
            };

            unsafe {
                // 1. Remove da Barra de Tarefas e Alt+Tab (WS_EX_TOOLWINDOW, limpa WS_EX_APPWINDOW)
                const WS_EX_APPWINDOW_BITS: u32 = 0x0004_0000;
                let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                let hud_ex =
                    (ex_style | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0) & !WS_EX_APPWINDOW_BITS;
                let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, hud_ex as i32);

                // 2. Desativa animação nativa de janela abrindo/fechando do Windows (DWMWA_TRANSITIONS_FORCEDISABLED = 3)
                let disable_transitions: i32 = 1;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWINDOWATTRIBUTE(3),
                    &disable_transitions as *const i32 as *const _,
                    std::mem::size_of::<i32>() as u32,
                );

                // 3. Sem cantos arredondados nas bordas externas do monitor (DWMWCP_DONOTROUND = 1)
                let no_round: i32 = 1;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWINDOWATTRIBUTE(33),
                    &no_round as *const i32 as *const _,
                    std::mem::size_of::<i32>() as u32,
                );

                // 4. Estende transparência DWM para o compositor wgpu animar o fade-in suave de 0% -> 100%
                let margins = MARGINS {
                    cxLeftWidth: -1,
                    cxRightWidth: -1,
                    cyTopHeight: -1,
                    cyBottomHeight: -1,
                };
                let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

                // 5. Resolve o retângulo exato do monitor ativo (`rcMonitor`)
                let [left, top, width, height] = if let Some(r) = monitor_rect {
                    r
                } else {
                    let hmonitor = if let Some(ref_raw) = reference_hwnd.filter(|&v| v != 0) {
                        let ref_h = HWND(ref_raw as *mut _);
                        if IsWindow(ref_h).as_bool() {
                            MonitorFromWindow(ref_h, MONITOR_DEFAULTTONEAREST)
                        } else {
                            MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY)
                        }
                    } else {
                        MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY)
                    };

                    let mut mon_info = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    if !hmonitor.0.is_null() && GetMonitorInfoW(hmonitor, &mut mon_info).as_bool()
                    {
                        let rc = mon_info.rcMonitor;
                        [
                            rc.left,
                            rc.top,
                            (rc.right - rc.left).max(800),
                            (rc.bottom - rc.top).max(600),
                        ]
                    } else {
                        [0, 0, 1920, 1080]
                    }
                };

                // 6. Cobre 100% do monitor ativo por cima do jogo sem bordas e captura foco para ESC instantâneo
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    left,
                    top,
                    width,
                    height,
                    SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                );
                let _ = SetForegroundWindow(hwnd);
            }
        })
        .ok();
}

