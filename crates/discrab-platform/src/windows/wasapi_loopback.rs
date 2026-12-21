//! Captura de Áudio Isolado por Processo (Windows 10 Build 20348+ / Windows 11 WASAPI Process Loopback).
//! - PID > 0: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE (somente o jogo/janela alvo)
//! - PID == 0: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE (todo o PC excluindo o Discord)

use crate::{PcmAudioPacket, ProcessAudioBackend};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::broadcast;
use tracing::{error, info, warn};

pub const AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK: u32 = 1;
pub const PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE: u32 = 0;
pub const PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE: u32 = 1;

const STREAMFLAGS_AUTOCONVERTPCM: u32 = 0x80000000;
const STREAMFLAGS_SRC_DEFAULT_QUALITY: u32 = 0x08000000;

pub struct ProcessAudioCapturer {
    active_flag: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    target_pid: Arc<Mutex<Option<u32>>>,
    active_pids: Arc<Mutex<Vec<u32>>>,
    audio_sender: broadcast::Sender<PcmAudioPacket>,
}

impl Default for ProcessAudioCapturer {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessAudioCapturer {
    pub fn new() -> Self {
        let (tx, _rx) = broadcast::channel(512);
        Self {
            active_flag: Arc::new(Mutex::new(None)),
            target_pid: Arc::new(Mutex::new(None)),
            active_pids: Arc::new(Mutex::new(Vec::new())),
            audio_sender: tx,
        }
    }
}

impl ProcessAudioBackend for ProcessAudioCapturer {
    fn subscribe(&self) -> broadcast::Receiver<PcmAudioPacket> {
        self.audio_sender.subscribe()
    }

    fn is_running(&self) -> bool {
        self.active_flag
            .lock()
            .unwrap()
            .as_ref()
            .map(|f| f.load(Ordering::SeqCst))
            .unwrap_or(false)
    }

    fn current_pid(&self) -> Option<u32> {
        *self.target_pid.lock().unwrap()
    }

    fn stop(&self) {
        if let Some(flag) = self.active_flag.lock().unwrap().take() {
            flag.store(false, Ordering::SeqCst);
        }
        *self.target_pid.lock().unwrap() = None;
        self.active_pids.lock().unwrap().clear();
    }

    fn start_multiple(&self, pids: Vec<u32>) -> Result<(), String> {
        let mut effective_pids = Vec::new();
        for p in pids {
            if !effective_pids.contains(&p) {
                effective_pids.push(p);
            }
        }
        if effective_pids.is_empty() {
            effective_pids.push(0);
        }

        if self.is_running() && *self.active_pids.lock().unwrap() == effective_pids {
            return Ok(());
        }

        self.stop();
        std::thread::sleep(Duration::from_millis(25));

        let new_flag = Arc::new(AtomicBool::new(true));
        let primary_pid = effective_pids.first().copied().unwrap_or(0);
        {
            *self.active_flag.lock().unwrap() = Some(new_flag.clone());
            *self.target_pid.lock().unwrap() = Some(primary_pid);
            *self.active_pids.lock().unwrap() = effective_pids.clone();
        }

        for target_pid in effective_pids {
            let running_flag = new_flag.clone();
            let sender = self.audio_sender.clone();
            std::thread::Builder::new()
                .name(format!("wasapi-loopback-pid-{}", target_pid))
                .spawn(move || {
                    if let Err(e) = run_wasapi_capture_loop(target_pid, running_flag, sender) {
                        error!("[WASAPI] Falha na captura do PID {}: {}", target_pid, e);
                    }
                })
                .map_err(|e| format!("Falha ao iniciar thread WASAPI para PID {}: {}", target_pid, e))?;
        }

        Ok(())
    }

    fn start(&self, pid: u32) -> Result<(), String> {
        self.start_multiple(vec![pid])
    }
}

#[repr(C)]
struct AudioClientProcessLoopbackParams {
    target_process_id: u32,
    process_loopback_mode: u32,
}

#[repr(C)]
struct AudioClientActivationParams {
    activation_type: u32,
    process_loopback_params: AudioClientProcessLoopbackParams,
}

#[repr(C)]
struct CustomPropVariantBlob {
    vt: u16,
    reserved1: u16,
    reserved2: u16,
    reserved3: u16,
    cb_size: u32,
    _pad: u32,
    p_blob_data: *mut u8,
}

#[repr(C)]
#[allow(non_snake_case)]
struct CompletionHandlerVtbl {
    QueryInterface: unsafe extern "system" fn(
        *mut std::ffi::c_void,
        *const windows::core::GUID,
        *mut *mut std::ffi::c_void,
    ) -> windows::core::HRESULT,
    AddRef: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
    Release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
    ActivateCompleted: unsafe extern "system" fn(
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
    ) -> windows::core::HRESULT,
}

#[repr(C)]
#[allow(non_snake_case)]
struct AsyncOperationVtbl {
    QueryInterface: unsafe extern "system" fn(
        *mut std::ffi::c_void,
        *const windows::core::GUID,
        *mut *mut std::ffi::c_void,
    ) -> windows::core::HRESULT,
    AddRef: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
    Release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
    GetActivateResult: unsafe extern "system" fn(
        *mut std::ffi::c_void,
        *mut windows::core::HRESULT,
        *mut *mut std::ffi::c_void,
    ) -> windows::core::HRESULT,
}

#[repr(C)]
#[allow(dead_code)]
struct CompletionHandlerData {
    vtbl: &'static CompletionHandlerVtbl,
    ref_count: std::sync::atomic::AtomicU32,
    event: windows::Win32::Foundation::HANDLE,
    result: Mutex<Option<windows::Win32::Media::Audio::IAudioClient>>,
}

static COMPLETION_VTBL: CompletionHandlerVtbl = CompletionHandlerVtbl {
    QueryInterface: query_interface,
    AddRef: add_ref,
    Release: release,
    ActivateCompleted: activate_completed,
};

unsafe extern "system" fn query_interface(
    this: *mut std::ffi::c_void,
    _riid: *const windows::core::GUID,
    ppv: *mut *mut std::ffi::c_void,
) -> windows::core::HRESULT {
    if ppv.is_null() {
        return windows::Win32::Foundation::E_INVALIDARG;
    }
    *ppv = this;
    add_ref(this);
    windows::core::HRESULT(0)
}

unsafe extern "system" fn add_ref(this: *mut std::ffi::c_void) -> u32 {
    let data = &*(this as *mut CompletionHandlerData);
    data.ref_count.fetch_add(1, Ordering::SeqCst) + 1
}

unsafe extern "system" fn release(this: *mut std::ffi::c_void) -> u32 {
    let data = &*(this as *mut CompletionHandlerData);
    data.ref_count.fetch_sub(1, Ordering::SeqCst) - 1
}

unsafe extern "system" fn activate_completed(
    this: *mut std::ffi::c_void,
    operation: *mut std::ffi::c_void,
) -> windows::core::HRESULT {
    let data = &*(this as *mut CompletionHandlerData);
    if !operation.is_null() {
        let op_vtable = *(operation as *mut *const AsyncOperationVtbl);
        let mut hr = windows::core::HRESULT(0);
        let mut punk: *mut std::ffi::c_void = std::ptr::null_mut();
        let res = ((*op_vtable).GetActivateResult)(operation, &mut hr, &mut punk);
        if res.0 == 0 && hr.0 == 0 && !punk.is_null() {
            let client: windows::Win32::Media::Audio::IAudioClient = std::mem::transmute(punk);
            *data.result.lock().unwrap() = Some(client);
        }
    }
    let _ = windows::Win32::System::Threading::SetEvent(data.event);
    windows::core::HRESULT(0)
}

#[allow(non_snake_case)]
type ActivateAudioInterfaceAsyncFn = unsafe extern "system" fn(
    deviceInterfacePath: windows::core::PCWSTR,
    riid: *const windows::core::GUID,
    activationParams: *const std::ffi::c_void,
    completionHandler: *mut std::ffi::c_void,
    activationOperation: *mut *mut std::ffi::c_void,
) -> windows::core::HRESULT;

static ACTIVATE_AUDIO_INTERFACE_ASYNC_FN: OnceLock<Result<usize, String>> = OnceLock::new();

unsafe fn get_activate_audio_interface_async() -> Result<ActivateAudioInterfaceAsyncFn, String> {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    let cached = ACTIVATE_AUDIO_INTERFACE_ASYNC_FN.get_or_init(|| {
        let mmdevapi = LoadLibraryW(windows::core::w!("mmdevapi.dll"))
            .map_err(|e| format!("Falha ao carregar mmdevapi.dll: {}", e))?;
        let proc = GetProcAddress(mmdevapi, windows::core::s!("ActivateAudioInterfaceAsync"))
            .ok_or_else(|| "ActivateAudioInterfaceAsync não suportado neste Windows".to_string())?;
        Ok(proc as usize)
    });

    match cached {
        Ok(addr) => Ok(std::mem::transmute::<usize, ActivateAudioInterfaceAsyncFn>(*addr)),
        Err(e) => Err(e.clone()),
    }
}

unsafe fn activate_process_loopback_client(
    target_pid: u32,
    loopback_mode: u32,
) -> Result<windows::Win32::Media::Audio::IAudioClient, String> {
    use windows::core::Interface;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Media::Audio::IAudioClient;
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    let activate_fn = get_activate_audio_interface_async()?;
    let event = CreateEventW(None, false, false, None)
        .map_err(|e| format!("CreateEventW falhou: {}", e))?;

    let handler_data = Arc::new(CompletionHandlerData {
        vtbl: &COMPLETION_VTBL,
        ref_count: std::sync::atomic::AtomicU32::new(1),
        event,
        result: Mutex::new(None),
    });

    let mut activation_params = AudioClientActivationParams {
        activation_type: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        process_loopback_params: AudioClientProcessLoopbackParams {
            target_process_id: target_pid,
            process_loopback_mode: loopback_mode,
        },
    };

    let pv = CustomPropVariantBlob {
        vt: 65, // VT_BLOB
        reserved1: 0,
        reserved2: 0,
        reserved3: 0,
        cb_size: std::mem::size_of::<AudioClientActivationParams>() as u32,
        _pad: 0,
        p_blob_data: &mut activation_params as *mut _ as *mut u8,
    };

    let mut async_op: *mut std::ffi::c_void = std::ptr::null_mut();
    let handler_ptr = Arc::as_ptr(&handler_data) as *mut std::ffi::c_void;

    let hr = activate_fn(
        windows::core::w!("VAD\\Process_Loopback"),
        &IAudioClient::IID,
        &pv as *const _ as *const std::ffi::c_void,
        handler_ptr,
        &mut async_op,
    );

    if hr.0 != 0 {
        if !async_op.is_null() {
            let op_vtable = *(async_op as *mut *const AsyncOperationVtbl);
            ((*op_vtable).Release)(async_op);
        }
        let _ = CloseHandle(event);
        return Err(format!("ActivateAudioInterfaceAsync HRESULT 0x{:08X}", hr.0));
    }

    let wait_res = WaitForSingleObject(event, 3500);
    if !async_op.is_null() {
        let op_vtable = *(async_op as *mut *const AsyncOperationVtbl);
        ((*op_vtable).Release)(async_op);
    }
    let _ = CloseHandle(event);

    if wait_res == windows::Win32::Foundation::WAIT_OBJECT_0 {
        if let Some(client) = handler_data.result.lock().unwrap().take() {
            return Ok(client);
        }
    }

    Err("Timeout ao ativar IAudioClient por processo".to_string())
}

pub fn find_discord_root_pid() -> Option<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        let mut discord_processes: Vec<(u32, u32)> = Vec::new();
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let null_pos = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name =
                    String::from_utf16_lossy(&entry.szExeFile[..null_pos]).to_lowercase();

                if exe_name == "discord.exe"
                    || exe_name == "discordcanary.exe"
                    || exe_name == "discordptb.exe"
                    || exe_name == "discorddevelopment.exe"
                {
                    discord_processes.push((entry.th32ProcessID, entry.th32ParentProcessID));
                }

                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);

        if discord_processes.is_empty() {
            return None;
        }

        let pids: std::collections::HashSet<u32> =
            discord_processes.iter().map(|&(p, _)| p).collect();
        let root = discord_processes
            .iter()
            .find(|(_, parent)| !pids.contains(parent))
            .map(|&(pid, _)| pid)
            .unwrap_or(discord_processes[0].0);

        Some(root)
    }
}

fn run_wasapi_capture_loop(
    pid: u32,
    running: Arc<AtomicBool>,
    sender: broadcast::Sender<PcmAudioPacket>,
) -> Result<(), String> {
    use std::ptr;
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, GetCurrentThread, SetThreadPriority, WaitForSingleObject,
        THREAD_PRIORITY_ABOVE_NORMAL,
    };

    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(|e| format!("CoInitializeEx falhou: {}", e))?;

        let (target_pid, loopback_mode) = if pid == crate::SYSTEM_AUDIO_INCLUDE_ALL_PID {
            let self_pid = std::process::id();
            info!(
                "[WASAPI] Capturando áudio do sistema incluindo Discord (excluindo DisCrab PID {})",
                self_pid
            );
            (Some(self_pid), PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE)
        } else if pid > 0 {
            (Some(pid), PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE)
        } else if let Some(d_pid) = find_discord_root_pid() {
            info!("[WASAPI] Excluindo árvore de processos do Discord (PID raiz {})", d_pid);
            (Some(d_pid), PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE)
        } else {
            let self_pid = std::process::id();
            (Some(self_pid), PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE)
        };

        let mut audio_client_opt: Option<IAudioClient> = None;
        if let Some(t_pid) = target_pid {
            match activate_process_loopback_client(t_pid, loopback_mode) {
                Ok(client) => audio_client_opt = Some(client),
                Err(err) => warn!("[WASAPI] Process Loopback indisponível ({}), usando fallback", err),
            }
        }

        let audio_client: IAudioClient = match audio_client_opt {
            Some(c) => c,
            None => {
                let enumerator: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                        .map_err(|e| format!("CoCreateInstance falhou: {}", e))?;
                let device = enumerator
                    .GetDefaultAudioEndpoint(eRender, eConsole)
                    .map_err(|e| format!("GetDefaultAudioEndpoint falhou: {}", e))?;
                device
                    .Activate::<IAudioClient>(CLSCTX_ALL, None)
                    .map_err(|e| format!("device.Activate falhou: {}", e))?
            }
        };

        let (wave_format_ptr, should_free) = match audio_client.GetMixFormat() {
            Ok(ptr) => (ptr, true),
            Err(_) => {
                let fmt = Box::new(WAVEFORMATEX {
                    wFormatTag: 3, // IEEE_FLOAT
                    nChannels: 2,
                    nSamplesPerSec: 48000,
                    nAvgBytesPerSec: 48000 * 2 * 4,
                    nBlockAlign: 8,
                    wBitsPerSample: 32,
                    cbSize: 0,
                });
                (Box::into_raw(fmt), false)
            }
        };

        let wf = &*wave_format_ptr;
        let sample_rate = wf.nSamplesPerSec;
        let channels = wf.nChannels;
        let bits_per_sample = wf.wBitsPerSample;

        let base_flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
        if audio_client
            .Initialize(AUDCLNT_SHAREMODE_SHARED, base_flags, 10_000_000, 0, wave_format_ptr, None)
            .is_err()
        {
            audio_client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    base_flags | STREAMFLAGS_AUTOCONVERTPCM | STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    10_000_000,
                    0,
                    wave_format_ptr,
                    None,
                )
                .map_err(|e| format!("IAudioClient::Initialize falhou: {}", e))?;
        }

        let event_handle = CreateEventW(None, false, false, None)
            .map_err(|e| format!("CreateEventW falhou: {}", e))?;
        audio_client
            .SetEventHandle(event_handle)
            .map_err(|e| format!("SetEventHandle falhou: {}", e))?;

        let capture_client: IAudioCaptureClient = audio_client
            .GetService()
            .map_err(|e| format!("GetService falhou: {}", e))?;
        audio_client
            .Start()
            .map_err(|e| format!("audio_client.Start falhou: {}", e))?;

        let bytes_per_frame = (channels as usize) * ((bits_per_sample as usize) / 8);
        // Exact 20 ms batching (960 frames @ 48 kHz) matches the 20 ms encoder frame size 1:1,
        // eliminating the 30ms-vs-20ms bursty packet cadence that previously starved jitter buffers.
        let batch_threshold_bytes = ((sample_rate as usize) / 50).max(1) * bytes_per_frame;
        let mut accumulated = Vec::with_capacity(batch_threshold_bytes * 2);
        let mut batch_has_sound = false;
        // Keep streaming digital silence for ~600 ms (30 x 20 ms frames) after sound stops so brief
        // in-game pauses or dialog gaps never starve the remote jitter buffer or trigger re-priming cuts.
        const SILENCE_HANGOVER_FRAMES: u32 = 30;
        let mut silent_batches_sent: u32 = SILENCE_HANGOVER_FRAMES;

        while running.load(Ordering::SeqCst) {
            let wait_res = WaitForSingleObject(event_handle, 20);
            if wait_res == WAIT_OBJECT_0 {
                loop {
                    let mut data_ptr: *mut u8 = ptr::null_mut();
                    let mut frames: u32 = 0;
                    let mut flags: u32 = 0;

                    let hr = capture_client.GetBuffer(
                        &mut data_ptr,
                        &mut frames,
                        &mut flags,
                        None::<*mut u64>,
                        None::<*mut u64>,
                    );
                    if hr.is_err() || frames == 0 {
                        break;
                    }

                    let total_bytes = (frames as usize) * bytes_per_frame;
                    let is_silent_flag =
                        (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data_ptr.is_null();

                    if is_silent_flag {
                        accumulated.resize(accumulated.len() + total_bytes, 0);
                    } else {
                        let slice = std::slice::from_raw_parts(data_ptr, total_bytes);
                        if !batch_has_sound && slice.iter().any(|&b| b != 0) {
                            batch_has_sound = true;
                        }
                        accumulated.extend_from_slice(slice);
                    }
                    let _ = capture_client.ReleaseBuffer(frames);

                    while accumulated.len() >= batch_threshold_bytes {
                        let rest = accumulated.split_off(batch_threshold_bytes);
                        let packet_bytes = std::mem::replace(&mut accumulated, rest);
                        if batch_has_sound {
                            silent_batches_sent = 0;
                            let _ = sender.send(PcmAudioPacket {
                                pid,
                                sample_rate,
                                channels,
                                bits_per_sample,
                                pcm_data: packet_bytes,
                            });
                        } else if silent_batches_sent < SILENCE_HANGOVER_FRAMES {
                            silent_batches_sent += 1;
                            let _ = sender.send(PcmAudioPacket {
                                pid,
                                sample_rate,
                                channels,
                                bits_per_sample,
                                pcm_data: packet_bytes,
                            });
                        }
                        if accumulated.is_empty() {
                            batch_has_sound = false;
                        }
                    }
                }
            }
        }

        let _ = audio_client.Stop();
        let _ = CloseHandle(event_handle);
        if should_free {
            CoTaskMemFree(Some(wave_format_ptr as *mut _));
        } else {
            let _ = Box::from_raw(wave_format_ptr as *mut WAVEFORMATEX);
        }
        CoUninitialize();
    }

    Ok(())
}
