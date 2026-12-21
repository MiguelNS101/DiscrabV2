//! Auto-Atualizador Nativo do DisCrab V2 (GitHub Releases -> Self-Updater 100% Nativo em Rust)
//!
//! Arquitetura blindada em 2 camadas (zero dependência de Tauri / Node / scripts externos):
//! - Camada 1 (Primária — 100% Nativa Rust):
//!   Executa o próprio binário baixado (`*.update.exe`) em modo `--apply-update`.
//!   1. O app antigo aguarda handshake explícito (`ready-file`) antes de fechar — nunca fecha às cegas.
//!   2. O helper nativo espera via kernel Win32 (`OpenProcess` + `WaitForSingleObject`) o PID antigo sair 100%.
//!   3. Substitui o executável alvo com retentativas (Windows Defender/OneDrive), verificação de tamanho e
//!      elevação UAC nativa (`ShellExecuteExW("runas")`) caso esteja em pasta protegida (`Program Files`).
//!   4. Reinicia a nova versão com `--updated --cleanup-file <helper>` (com fallback `ShellExecuteExW`).
//! - Camada 2 (Fallback de compatibilidade):
//!   Script PowerShell UTF-8 BOM via caminho absoluto (com flags Win32 válidas, sem misturar `DETACHED_PROCESS`)
//!   também protegido por handshake explícito de `ready-file`.

use discrab_core::{APP_VERSION, FIXED_GITHUB_REPO};
use futures_lite::StreamExt;
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub release_title: String,
    pub release_notes: String,
    pub published_at: String,
    pub download_url: Option<String>,
    pub asset_name: Option<String>,
    pub asset_size_mb: f64,
    pub html_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateProgress {
    pub stage: String,
    pub downloaded_mb: f64,
    pub total_mb: f64,
    pub percent: u8,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NativeUpdaterMode {
    Apply {
        old_pid: u32,
        target_exe: PathBuf,
        backup_exe: PathBuf,
        ready_file: Option<PathBuf>,
    },
    ApplyElevated {
        source_exe: PathBuf,
        target_exe: PathBuf,
        backup_exe: PathBuf,
    },
}

/// Strips Windows extended-length UNC prefix (`\\?\`) so Win32 APIs, `ShellExecuteExW` and
/// PowerShell scripts always receive standard paths (`C:\...`).
pub fn strip_unc_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{stripped}"))
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

fn updater_log_path() -> PathBuf {
    strip_unc_prefix(&std::env::temp_dir()).join("discrab_updater.log")
}

fn append_updater_log(log_path: &Path, message: &str) {
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = writeln!(f, "{message}");
        let _ = f.flush();
    }
}

fn reset_updater_log(log_path: &Path, header: &str) {
    if let Ok(mut f) = std::fs::File::create(log_path) {
        let _ = writeln!(f, "{header}");
        let _ = f.flush();
    }
}

fn parse_apply_update_args(args: &[String]) -> Option<NativeUpdaterMode> {
    let first = args.first()?.as_str();
    let find_flag = |flag: &str| -> Option<String> {
        args.windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].clone())
    };

    match first {
        "--apply-update" => {
            let old_pid = find_flag("--pid")?.parse::<u32>().ok()?;
            let target_exe = PathBuf::from(find_flag("--target")?);
            let backup_exe = PathBuf::from(find_flag("--backup")?);
            let ready_file = find_flag("--ready-file").map(PathBuf::from);
            Some(NativeUpdaterMode::Apply {
                old_pid,
                target_exe,
                backup_exe,
                ready_file,
            })
        }
        "--apply-update-elevated" => {
            let source_exe = PathBuf::from(find_flag("--source")?);
            let target_exe = PathBuf::from(find_flag("--target")?);
            let backup_exe = PathBuf::from(find_flag("--backup")?);
            Some(NativeUpdaterMode::ApplyElevated {
                source_exe,
                target_exe,
                backup_exe,
            })
        }
        _ => None,
    }
}

/// Extracts any `--cleanup-file <path>` arguments passed to the newly relaunched DisCrab V2.
pub fn extract_cleanup_files_from_args(args: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--cleanup-file" {
            if let Some(path) = args.get(i + 1) {
                if !path.trim().is_empty() {
                    out.push(PathBuf::from(path));
                }
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

pub fn cleanup_old_executable() {
    cleanup_old_executable_with_extra(Vec::new());
}

pub fn cleanup_old_executable_with_extra(extra_paths: Vec<PathBuf>) {
    std::thread::spawn(move || {
        // Give the updater helper process a moment to finish exiting so its `.update.exe` can be deleted.
        std::thread::sleep(Duration::from_millis(900));

        let mut candidates: Vec<PathBuf> = extra_paths;
        if let Ok(current_exe_raw) = std::env::current_exe() {
            let current_exe = strip_unc_prefix(&current_exe_raw);
            let parent = current_exe.parent().unwrap_or(Path::new("."));
            let stem = current_exe
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("DisCrabV2");
            let temp_dir = strip_unc_prefix(&std::env::temp_dir());

            candidates.extend([
                parent.join(format!("{}.old.exe", stem)),
                parent.join(format!("{}.update.tmp", stem)),
                parent.join(format!("{}.update.exe", stem)),
                temp_dir.join(format!("{}.update.exe", stem)),
                parent.join("DisCrabV2.old.exe"),
                parent.join("DisCrab.old.exe"),
                temp_dir.join("discrab_apply_update.cmd"),
                temp_dir.join("discrab_apply_update.ps1"),
            ]);
        }

        // Retry up to 10 times (5s total) in case the helper or Defender still holds a brief lock.
        for attempt in 0..10 {
            let mut any_remaining = false;
            for file in &candidates {
                if file.exists() && std::fs::remove_file(file).is_err() {
                    any_remaining = true;
                }
            }
            if !any_remaining {
                break;
            }
            if attempt < 9 {
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    });
}

/// Replaces `target_exe` with `source_exe` while verifying the copied file size.
/// Retries across transient locks (Windows Defender, OneDrive, Explorer) and restores
/// `backup_exe` -> `target_exe` if any copy step fails mid-way.
fn replace_executable_with_retries(
    source_exe: &Path,
    target_exe: &Path,
    backup_exe: &Path,
    max_attempts: usize,
    retry_delay: Duration,
    log_path: &Path,
) -> Result<(), std::io::Error> {
    if source_exe == target_exe {
        return Ok(());
    }

    let expected_len = std::fs::metadata(source_exe)?.len();
    if expected_len == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Executavel baixado esta vazio (0 bytes)",
        ));
    }

    let mut last_err = std::io::Error::other("Falha desconhecida ao substituir executavel");

    for attempt in 1..=max_attempts {
        // Strategy 1: atomic move-aside of target -> backup, then copy source -> target
        let _ = std::fs::remove_file(backup_exe);
        let moved_target = if target_exe.exists() {
            std::fs::rename(target_exe, backup_exe).is_ok()
        } else {
            false
        };

        match std::fs::copy(source_exe, target_exe) {
            Ok(copied)
                if copied == expected_len
                    && std::fs::metadata(target_exe)
                        .map(|m| m.len() == expected_len)
                        .unwrap_or(false) =>
            {
                append_updater_log(
                    log_path,
                    &format!(
                        "Substituicao concluida na tentativa {attempt} ({copied} bytes verificados)."
                    ),
                );
                return Ok(());
            }
            Ok(copied) => {
                last_err = std::io::Error::other(format!(
                    "Tamanho copiado divergente ({copied} != {expected_len})"
                ));
                if moved_target {
                    let _ = std::fs::remove_file(target_exe);
                    let _ = std::fs::rename(backup_exe, target_exe);
                }
            }
            Err(err) => {
                if moved_target && !target_exe.exists() {
                    let _ = std::fs::rename(backup_exe, target_exe);
                }
                let is_perm_denied = err.kind() == std::io::ErrorKind::PermissionDenied;
                append_updater_log(
                    log_path,
                    &format!("Tentativa {attempt}/{max_attempts} bloqueada: {err}"),
                );
                last_err = err;
                // Bail early after 3 attempts on PermissionDenied so UAC elevation triggers promptly.
                if is_perm_denied && attempt >= 3 {
                    break;
                }
            }
        }

        if attempt < max_attempts {
            std::thread::sleep(retry_delay);
        }
    }

    // Safety rollback: ensure target_exe is never left missing
    if !target_exe.exists() && backup_exe.exists() {
        append_updater_log(
            log_path,
            "Executavel alvo ausente apos erro; restaurando backup anterior.",
        );
        let _ = std::fs::rename(backup_exe, target_exe);
    }

    Err(last_err)
}

#[cfg(windows)]
fn wait_for_pid_exit(old_pid: u32, log_path: &Path) {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };

    unsafe {
        let handle_res = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, old_pid);
        let (handle, can_terminate) = match handle_res {
            Ok(h) => (h, true),
            Err(_) => match OpenProcess(PROCESS_SYNCHRONIZE, false, old_pid) {
                Ok(h) => (h, false),
                Err(_) => {
                    append_updater_log(
                        log_path,
                        &format!("Processo antigo (PID {old_pid}) ja encerrado."),
                    );
                    return;
                }
            },
        };

        append_updater_log(
            log_path,
            &format!("Aguardando encerramento do processo antigo (PID {old_pid})..."),
        );
        let wait_res = WaitForSingleObject(handle, 15_000);
        if wait_res != WAIT_OBJECT_0 {
            append_updater_log(
                log_path,
                "Timeout aguardando encerramento; finalizando processo antigo...",
            );
            if can_terminate {
                let _ = TerminateProcess(handle, 0);
                let _ = WaitForSingleObject(handle, 3_000);
            }
        } else {
            append_updater_log(log_path, "Processo antigo encerrado com sucesso.");
        }
        let _ = CloseHandle(handle);
    }
}

#[cfg(not(windows))]
fn wait_for_pid_exit(_old_pid: u32, _log_path: &Path) {
    std::thread::sleep(Duration::from_millis(500));
}

#[cfg(any(windows, test))]
fn quote_windows_arg(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in s.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn run_shell_execute_windows(
    verb: &str,
    file: &Path,
    params: &str,
    working_dir: &Path,
    show_window: bool,
    wait_ms: Option<u32>,
) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::WaitForSingleObject;
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};

    let verb_w = to_wide_null(verb);
    let file_w = to_wide_null(&file.to_string_lossy());
    let params_w = to_wide_null(params);
    let dir_w = to_wide_null(&working_dir.to_string_lossy());

    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb_w.as_ptr()),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: PCWSTR(params_w.as_ptr()),
        lpDirectory: PCWSTR(dir_w.as_ptr()),
        nShow: if show_window {
            SW_SHOWNORMAL.0
        } else {
            SW_HIDE.0
        },
        ..Default::default()
    };

    unsafe {
        ShellExecuteExW(&mut sei)
            .map_err(|e| format!("ShellExecuteExW ({verb}) falhou: {e}"))?;
        if !sei.hProcess.is_invalid() {
            if let Some(timeout) = wait_ms {
                let _ = WaitForSingleObject(sei.hProcess, timeout);
            }
            let _ = CloseHandle(sei.hProcess);
        }
    }
    Ok(())
}

#[cfg(windows)]
fn relaunch_updated_executable(target_exe: &Path, cleanup_helper: &Path, log_path: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    let target_dir = target_exe.parent().unwrap_or(Path::new("."));
    let cleanup_arg = cleanup_helper.to_string_lossy().to_string();

    append_updater_log(
        log_path,
        &format!("Iniciando nova versao: {}", target_exe.display()),
    );

    // Retry launch up to 5 times in case Windows Defender scans the newly written executable.
    for attempt in 1..=5 {
        match std::process::Command::new(target_exe)
            .args(["--updated", "--cleanup-file", &cleanup_arg])
            .current_dir(target_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NEW_PROCESS_GROUP)
            .spawn()
        {
            Ok(_) => {
                append_updater_log(
                    log_path,
                    &format!("Nova versao iniciada com sucesso (tentativa {attempt})."),
                );
                return;
            }
            Err(err) => {
                append_updater_log(
                    log_path,
                    &format!("Tentativa {attempt} de iniciar nova versao falhou: {err}"),
                );
                std::thread::sleep(Duration::from_millis(350));
            }
        }
    }

    // Fallback via ShellExecuteExW("open")
    let params = format!("--updated --cleanup-file {}", quote_windows_arg(&cleanup_arg));
    match run_shell_execute_windows("open", target_exe, &params, target_dir, true, None) {
        Ok(()) => append_updater_log(log_path, "Nova versao iniciada via ShellExecuteExW."),
        Err(err) => append_updater_log(log_path, &format!("Fallback ShellExecuteExW falhou: {err}")),
    }
}

#[cfg(not(windows))]
fn relaunch_updated_executable(target_exe: &Path, cleanup_helper: &Path, log_path: &Path) {
    let target_dir = target_exe.parent().unwrap_or(Path::new("."));
    let cleanup_arg = cleanup_helper.to_string_lossy().to_string();
    let res = std::process::Command::new(target_exe)
        .args(["--updated", "--cleanup-file", &cleanup_arg])
        .current_dir(target_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Err(err) = res {
        append_updater_log(log_path, &format!("Falha ao reiniciar nova versao: {err}"));
    }
}

/// Entry-point hook called at the VERY TOP of `main()` before single-instance, cleanup, or GUI init.
/// Returns `true` if this process ran in self-updater helper mode (`--apply-update` or
/// `--apply-update-elevated`) and `main()` should exit immediately.
pub fn run_native_apply_update_if_requested() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(mode) = parse_apply_update_args(&args) else {
        return false;
    };

    let log_path = updater_log_path();

    match mode {
        NativeUpdaterMode::ApplyElevated {
            source_exe,
            target_exe,
            backup_exe,
        } => {
            append_updater_log(
                &log_path,
                &format!(
                    "[UAC] Substituicao elevada iniciada: {} -> {}",
                    source_exe.display(),
                    target_exe.display()
                ),
            );
            let _ = replace_executable_with_retries(
                &source_exe,
                &target_exe,
                &backup_exe,
                15,
                Duration::from_millis(250),
                &log_path,
            );
            let _ = std::fs::remove_file(&backup_exe);
            true
        }
        NativeUpdaterMode::Apply {
            old_pid,
            target_exe,
            backup_exe,
            ready_file,
        } => {
            reset_updater_log(
                &log_path,
                &format!(
                    "=== DisCrab V2 Native Self-Updater (old PID {old_pid}, helper PID {}) ===",
                    std::process::id()
                ),
            );

            // 1. Signal immediately to the old process that the native helper is alive and ready.
            if let Some(ref rf) = ready_file {
                if let Err(err) = std::fs::write(rf, b"READY") {
                    append_updater_log(&log_path, &format!("Aviso: falha ao gravar ready-file: {err}"));
                } else {
                    append_updater_log(&log_path, "Handshake READY enviado ao processo antigo.");
                }
            }

            let self_exe = match std::env::current_exe() {
                Ok(p) => strip_unc_prefix(&p),
                Err(err) => {
                    append_updater_log(
                        &log_path,
                        &format!("ERRO CRITICO: current_exe falhou: {err}"),
                    );
                    return true;
                }
            };

            // 2. Wait deterministically for old process to exit completely (releases file lock & port 45790).
            wait_for_pid_exit(old_pid, &log_path);
            std::thread::sleep(Duration::from_millis(300));

            // 3. Replace target executable with this newly downloaded binary.
            let replace_res = replace_executable_with_retries(
                &self_exe,
                &target_exe,
                &backup_exe,
                25,
                Duration::from_millis(300),
                &log_path,
            );

            // 4. If replacement failed on Windows (e.g. Program Files UAC), elevate just the copy step.
            #[cfg(windows)]
            if let Err(ref err) = replace_res {
                append_updater_log(
                    &log_path,
                    &format!("Substituicao padrao falhou ({err}); tentando elevacao UAC nativa..."),
                );
                let params = format!(
                    "--apply-update-elevated --source {} --target {} --backup {}",
                    quote_windows_arg(&self_exe.to_string_lossy()),
                    quote_windows_arg(&target_exe.to_string_lossy()),
                    quote_windows_arg(&backup_exe.to_string_lossy()),
                );
                let temp_dir = strip_unc_prefix(&std::env::temp_dir());
                match run_shell_execute_windows(
                    "runas",
                    &self_exe,
                    &params,
                    &temp_dir,
                    false,
                    Some(30_000),
                ) {
                    Ok(()) => append_updater_log(&log_path, "Processo elevado UAC finalizado."),
                    Err(uac_err) => {
                        append_updater_log(&log_path, &format!("Elevacao UAC falhou: {uac_err}"));
                    }
                }
            }
            #[cfg(not(windows))]
            let _ = replace_res;

            // 5. Safety rollback if destination somehow disappeared.
            if !target_exe.exists() && backup_exe.exists() {
                append_updater_log(&log_path, "Destino ausente; restaurando backup anterior.");
                let _ = std::fs::rename(&backup_exe, &target_exe);
            }

            // 6. Clean up backup and ready-file.
            let _ = std::fs::remove_file(&backup_exe);
            if let Some(ref rf) = ready_file {
                let _ = std::fs::remove_file(rf);
            }

            // 7. Relaunch updated DisCrab V2 (non-elevated!).
            if target_exe.exists() {
                relaunch_updated_executable(&target_exe, &self_exe, &log_path);
            } else {
                append_updater_log(&log_path, "ERRO CRITICO: Executavel final nao encontrado!");
            }

            std::thread::sleep(Duration::from_millis(120));
            true
        }
    }
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let parse_semver = |s: &str| -> Vec<u32> {
        let trimmed = s.trim().trim_start_matches(['v', 'V']);
        let core = trimmed
            .split(|c: char| !c.is_ascii_digit() && c != '.')
            .find(|seg| !seg.is_empty() && seg.chars().any(|c| c.is_ascii_digit()))
            .unwrap_or("");
        core.split('.')
            .filter(|p| !p.is_empty())
            .filter_map(|p| p.parse::<u32>().ok())
            .collect()
    };

    let cur = parse_semver(current);
    let lat = parse_semver(latest);
    if cur.is_empty() || lat.is_empty() {
        return false;
    }

    let max_len = cur.len().max(lat.len());
    for i in 0..max_len {
        let c = *cur.get(i).unwrap_or(&0);
        let l = *lat.get(i).unwrap_or(&0);
        if l > c {
            return true;
        } else if l < c {
            return false;
        }
    }
    false
}

pub fn apply_atomic_exe_swap(
    current_exe: &Path,
    temp_update_path: &Path,
    backup_old_path: &Path,
) -> bool {
    let _ = std::fs::remove_file(backup_old_path);
    if std::fs::rename(current_exe, backup_old_path).is_ok() {
        if std::fs::rename(temp_update_path, current_exe).is_ok() {
            return true;
        }
        if std::fs::copy(temp_update_path, current_exe).is_ok() {
            let _ = std::fs::remove_file(temp_update_path);
            return true;
        }
        let _ = std::fs::rename(backup_old_path, current_exe);
    }
    false
}

fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Builds a Unicode-safe PowerShell fallback updater script (written with UTF-8 BOM) that:
/// 1. Signals readiness via `$ready` so the old process knows PowerShell actually started
/// 2. Waits deterministically via kernel handle for `old_pid` to exit completely
/// 3. Retries file replacement up to 20 times (survives Windows Defender scan locks & cross-drive `%TEMP%` moves)
/// 4. Falls back to `-Verb RunAs` UAC elevation if installed in a protected folder like `Program Files`
/// 5. Rolls back `backup_old` -> `current_exe` if replacement somehow left `current_exe` missing
/// 6. Relaunches the updated executable with `--updated` and cleans up temporary files
pub fn build_windows_update_ps_script(
    old_pid: u32,
    temp_update_str: &str,
    current_exe_str: &str,
    backup_old_str: &str,
    exe_dir_str: &str,
    log_path_str: &str,
    ready_file_str: &str,
) -> String {
    let tmp_q = ps_single_quote(temp_update_str);
    let dst_q = ps_single_quote(current_exe_str);
    let bak_q = ps_single_quote(backup_old_str);
    let dir_q = ps_single_quote(exe_dir_str);
    let log_q = ps_single_quote(log_path_str);
    let rdy_q = ps_single_quote(ready_file_str);

    format!(
        "\u{FEFF}$ErrorActionPreference = 'SilentlyContinue'\r\n\
         $oldPid = {old_pid}\r\n\
         $tmp = {tmp_q}\r\n\
         $dst = {dst_q}\r\n\
         $bak = {bak_q}\r\n\
         $dir = {dir_q}\r\n\
         $log = {log_q}\r\n\
         $rdy = {rdy_q}\r\n\
         try {{ Set-Content -LiteralPath $rdy -Value 'READY' -Encoding ASCII }} catch {{}}\r\n\
         function Log([string]$m) {{\r\n\
           try {{ Add-Content -LiteralPath $log -Value \"$(Get-Date -Format 'HH:mm:ss.fff') $m\" -Encoding UTF8 }} catch {{}}\r\n\
         }}\r\n\
         try {{ Set-Content -LiteralPath $log -Value \"=== DisCrab V2 PowerShell Fallback Updater (PID $oldPid) ===\" -Encoding UTF8 }} catch {{}}\r\n\
         \r\n\
         # 1. Wait deterministically for old process to exit completely (frees file locks & port 45790)\r\n\
         try {{\r\n\
           $proc = [System.Diagnostics.Process]::GetProcessById($oldPid)\r\n\
           if ($proc -and -not $proc.HasExited) {{\r\n\
             Log 'Aguardando encerramento do processo antigo...'\r\n\
             $exited = $proc.WaitForExit(12000)\r\n\
             if (-not $exited) {{\r\n\
               Log 'Forcando encerramento do processo antigo apos timeout.'\r\n\
               Stop-Process -Id $oldPid -Force -ErrorAction SilentlyContinue\r\n\
               Start-Sleep -Milliseconds 600\r\n\
             }}\r\n\
           }}\r\n\
         }} catch {{\r\n\
           Log 'Processo antigo ja encerrado.'\r\n\
         }}\r\n\
         Start-Sleep -Milliseconds 350\r\n\
         \r\n\
         # 2. Replace executable with retries (survives Defender scan locks & cross-drive TEMP)\r\n\
         if (Test-Path -LiteralPath $tmp) {{\r\n\
           Log 'Aplicando substituicao do executavel...'\r\n\
           $replaced = $false\r\n\
           for ($i = 1; $i -le 20; $i++) {{\r\n\
             try {{\r\n\
               if (Test-Path -LiteralPath $bak) {{ Remove-Item -LiteralPath $bak -Force -ErrorAction SilentlyContinue }}\r\n\
               if (Test-Path -LiteralPath $dst) {{\r\n\
                 Move-Item -LiteralPath $dst -Destination $bak -Force -ErrorAction Stop\r\n\
               }}\r\n\
               Move-Item -LiteralPath $tmp -Destination $dst -Force -ErrorAction Stop\r\n\
               $replaced = $true\r\n\
               Log \"Substituicao via Move-Item concluida na tentativa $i.\"\r\n\
               break\r\n\
             }} catch {{\r\n\
               try {{\r\n\
                 Copy-Item -LiteralPath $tmp -Destination $dst -Force -ErrorAction Stop\r\n\
                 Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue\r\n\
                 $replaced = $true\r\n\
                 Log \"Substituicao via Copy-Item concluida na tentativa $i.\"\r\n\
                 break\r\n\
               }} catch {{\r\n\
                 Log \"Tentativa $i bloqueada: $($_.Exception.Message)\"\r\n\
                 Start-Sleep -Milliseconds 400\r\n\
               }}\r\n\
             }}\r\n\
           }}\r\n\
           if (-not $replaced -and (Test-Path -LiteralPath $tmp)) {{\r\n\
             Log 'Tentando elevacao UAC (-Verb RunAs) para substituir executavel...'\r\n\
             $tQ = $tmp.Replace('''','''''')\r\n\
             $dQ = $dst.Replace('''','''''')\r\n\
             $elevCmd = \"Copy-Item -LiteralPath '$tQ' -Destination '$dQ' -Force; Remove-Item -LiteralPath '$tQ' -Force -ErrorAction SilentlyContinue\"\r\n\
             try {{\r\n\
               Start-Process -FilePath 'powershell.exe' -ArgumentList @('-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-WindowStyle','Hidden','-Command',$elevCmd) -Verb RunAs -WindowStyle Hidden -Wait\r\n\
             }} catch {{\r\n\
               Log \"Elevacao UAC cancelada ou falhou: $($_.Exception.Message)\"\r\n\
             }}\r\n\
           }}\r\n\
         }}\r\n\
         \r\n\
         # 3. Safety rollback if destination somehow disappeared\r\n\
         if (-not (Test-Path -LiteralPath $dst) -and (Test-Path -LiteralPath $bak)) {{\r\n\
           Log 'Destino ausente; restaurando backup anterior.'\r\n\
           Move-Item -LiteralPath $bak -Destination $dst -Force -ErrorAction SilentlyContinue\r\n\
         }}\r\n\
         \r\n\
         # 4. Cleanup backup & relaunch updated DisCrab V2\r\n\
         if (Test-Path -LiteralPath $bak) {{\r\n\
           Remove-Item -LiteralPath $bak -Force -ErrorAction SilentlyContinue\r\n\
         }}\r\n\
         Remove-Item -LiteralPath $rdy -Force -ErrorAction SilentlyContinue\r\n\
         if (Test-Path -LiteralPath $dst) {{\r\n\
           Log \"Iniciando nova versao: $dst\"\r\n\
           try {{\r\n\
             Start-Process -FilePath $dst -WorkingDirectory $dir -ArgumentList '--updated' -ErrorAction Stop\r\n\
             Log 'Nova versao iniciada com sucesso.'\r\n\
           }} catch {{\r\n\
             Log \"Falha em Start-Process: $($_.Exception.Message); tentando fallback explorer.exe\"\r\n\
             try {{ Start-Process -FilePath 'explorer.exe' -ArgumentList $dst }} catch {{}}\r\n\
           }}\r\n\
         }} else {{\r\n\
           Log 'ERRO CRITICO: Executavel final nao encontrado!'\r\n\
         }}\r\n\
         Remove-Item -LiteralPath $MyInvocation.MyCommand.Path -Force -ErrorAction SilentlyContinue\r\n"
    )
}

#[cfg(any(windows, test))]
fn wait_for_ready_handshake(
    child: &mut std::process::Child,
    ready_file: &Path,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if ready_file.exists() {
            return Ok(());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                // Re-check once in case the file was written right before exit
                if ready_file.exists() {
                    return Ok(());
                }
                return Err(format!(
                    "Processo atualizador encerrou prematuramente (status: {status})."
                ));
            }
            Ok(None) => {}
            Err(err) => {
                return Err(format!("Erro ao monitorar processo atualizador: {err}"));
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("Tempo limite aguardando confirmacao do atualizador.".into())
}

#[cfg(windows)]
fn resolve_powershell_exe() -> PathBuf {
    if let Ok(sys_root) = std::env::var("SystemRoot") {
        let candidate = PathBuf::from(sys_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from("powershell.exe")
}

/// Primary Layer 1 spawner: launches the freshly downloaded native Rust executable directly
/// in `--apply-update` mode (zero PowerShell, zero scripts, zero console flash).
#[cfg(windows)]
fn spawn_native_updater_helper(
    helper_exe: &Path,
    old_pid: u32,
    current_exe: &Path,
    backup_old_path: &Path,
    ready_file: &Path,
) -> Result<std::process::Child, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

    let temp_dir = strip_unc_prefix(&std::env::temp_dir());
    let pid_str = old_pid.to_string();
    let target_str = current_exe.to_string_lossy().to_string();
    let backup_str = backup_old_path.to_string_lossy().to_string();
    let ready_str = ready_file.to_string_lossy().to_string();

    let args = [
        "--apply-update",
        "--pid",
        pid_str.as_str(),
        "--target",
        target_str.as_str(),
        "--backup",
        backup_str.as_str(),
        "--ready-file",
        ready_str.as_str(),
    ];

    let flags_with_breakaway = CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB;
    let flags_no_breakaway = CREATE_NEW_PROCESS_GROUP;

    let mut last_err = String::new();
    // Retry up to 12 times (3s total) to survive Windows Defender scanning the freshly written .exe
    for attempt in 1..=12 {
        let try_spawn = |flags: u32| {
            std::process::Command::new(helper_exe)
                .args(args)
                .current_dir(&temp_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(flags)
                .spawn()
        };

        match try_spawn(flags_with_breakaway).or_else(|_| try_spawn(flags_no_breakaway)) {
            Ok(child) => return Ok(child),
            Err(err) => {
                last_err = format!("Falha ao iniciar atualizador nativo (tentativa {attempt}): {err}");
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }

    Err(last_err)
}

/// Fallback Layer 2 spawner: launches absolute-path `powershell.exe` with VALID Win32 flags
/// (`CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`, NEVER combined with `DETACHED_PROCESS`).
#[cfg(windows)]
fn spawn_detached_windows_updater(
    script_path: &Path,
    _exe_dir: &Path,
) -> Result<std::process::Child, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

    let ps_exe = resolve_powershell_exe();
    let temp_dir = strip_unc_prefix(&std::env::temp_dir());
    let script_arg = script_path.to_string_lossy().to_string();
    let ps_args = [
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-WindowStyle",
        "Hidden",
        "-File",
        &script_arg,
    ];

    // Tier 1: no-window + breakaway from Job Object (never combine CREATE_NO_WINDOW with DETACHED_PROCESS!)
    let flags_with_breakaway =
        CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB;
    if let Ok(child) = std::process::Command::new(&ps_exe)
        .args(ps_args)
        .current_dir(&temp_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(flags_with_breakaway)
        .spawn()
    {
        return Ok(child);
    }

    // Tier 2: retry WITHOUT CREATE_BREAKAWAY_FROM_JOB (fixes ERROR_ACCESS_DENIED inside restricted parent Jobs)
    let flags_no_breakaway = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
    std::process::Command::new(&ps_exe)
        .args(ps_args)
        .current_dir(&temp_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(flags_no_breakaway)
        .spawn()
        .map_err(|e| format!("Falha ao iniciar PowerShell para aplicar atualizacao: {e}"))
}

pub async fn check_github_release(repo_override: Option<&str>) -> Result<UpdateCheckResult, String> {
    let repo = repo_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(FIXED_GITHUB_REPO);
    let api_url = format!("https://api.github.com/repos/{}/releases/latest", repo);

    let client = reqwest::Client::builder()
        .user_agent("DisCrabV2-Updater/2.0")
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| format!("Erro ao criar cliente HTTP: {e}"))?;

    let resp = client
        .get(&api_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Falha ao consultar GitHub: {e}"))?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(format!("Nenhuma release publicada ainda em {repo}."));
    }
    if !resp.status().is_success() {
        return Err(format!("GitHub API retornou status {}", resp.status()));
    }

    let json: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("JSON inválido do GitHub: {e}"))?;

    let current_version = APP_VERSION.to_string();
    let tag_name = json["tag_name"]
        .as_str()
        .unwrap_or(&current_version)
        .to_string();
    let release_title = json["name"].as_str().unwrap_or(&tag_name).to_string();
    let release_notes = json["body"]
        .as_str()
        .unwrap_or("Sem notas detalhadas.")
        .to_string();
    let published_at = json["published_at"].as_str().unwrap_or("").to_string();
    let html_url = json["html_url"].as_str().unwrap_or("").to_string();

    let mut download_url = None;
    let mut asset_name = None;
    let mut asset_size_mb = 0.0;

    if let Some(assets) = json["assets"].as_array() {
        for asset in assets {
            let name = asset["name"].as_str().unwrap_or("");
            let lower = name.to_lowercase();
            let size_mb = ((asset["size"].as_u64().unwrap_or(0) as f64) / (1024.0 * 1024.0) * 10.0)
                .round()
                / 10.0;
            if lower.ends_with(".exe") && !lower.contains("cloudflared") {
                let prefers_v2 = lower.contains("v2") || lower.contains("portable");
                if download_url.is_none() || prefers_v2 {
                    download_url = asset["browser_download_url"].as_str().map(String::from);
                    asset_name = Some(name.to_string());
                    asset_size_mb = size_mb;
                }
            }
        }
    }

    Ok(UpdateCheckResult {
        has_update: is_newer_version(&current_version, &tag_name),
        current_version,
        latest_version: tag_name,
        release_title,
        release_notes,
        published_at,
        download_url,
        asset_name,
        asset_size_mb,
        html_url,
    })
}

pub async fn download_and_apply_update(
    download_url: String,
    progress_tx: mpsc::UnboundedSender<UpdateProgress>,
    on_before_restart: impl FnOnce(),
) -> Result<(), String> {
    let current_exe_raw: PathBuf = std::env::current_exe()
        .map_err(|e| format!("Executável atual não localizado: {e}"))?;
    let current_exe = strip_unc_prefix(&current_exe_raw);
    let exe_dir = current_exe
        .parent()
        .ok_or_else(|| "Diretório do executável inválido.".to_string())?
        .to_path_buf();
    let stem = current_exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("DisCrabV2");
    let temp_dir = strip_unc_prefix(&std::env::temp_dir());

    let mut temp_update_path = exe_dir.join(format!("{}.update.exe", stem));
    let backup_old_path = exe_dir.join(format!("{}.old.exe", stem));

    let _ = progress_tx.send(UpdateProgress {
        stage: "connecting".into(),
        downloaded_mb: 0.0,
        total_mb: 0.0,
        percent: 2,
        message: "Conectando ao GitHub Releases...".into(),
    });

    let client = reqwest::Client::builder()
        .user_agent("DisCrabV2-Updater/2.0")
        .connect_timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| format!("Cliente HTTP falhou: {e}"))?;

    let resp = client
        .get(&download_url)
        .send()
        .await
        .map_err(|e| format!("Falha ao baixar atualização: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("HTTP {} ao baixar executável", resp.status()));
    }

    let total_bytes = resp.content_length().unwrap_or(0);
    let total_mb = ((total_bytes as f64) / (1024.0 * 1024.0) * 10.0).round() / 10.0;

    let _ = std::fs::remove_file(&temp_update_path);
    let mut file = match std::fs::File::create(&temp_update_path) {
        Ok(f) => f,
        Err(_) => {
            temp_update_path = temp_dir.join(format!("{}.update.exe", stem));
            let _ = std::fs::remove_file(&temp_update_path);
            std::fs::File::create(&temp_update_path)
                .map_err(|e| format!("Sem permissão para criar arquivo temporário: {e}"))?
        }
    };

    let mut downloaded_bytes: u64 = 0;
    let mut stream = resp.bytes_stream();
    let mut checked_pe = false;
    let mut last_percent = 0u8;

    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| {
            let _ = std::fs::remove_file(&temp_update_path);
            format!("Erro durante download: {e}")
        })?;
        if !checked_pe && chunk.len() >= 2 {
            checked_pe = true;
            #[cfg(windows)]
            if chunk[0] != b'M' || chunk[1] != b'Z' {
                drop(file);
                let _ = std::fs::remove_file(&temp_update_path);
                return Err("O arquivo baixado não é um executável Windows válido (.exe).".into());
            }
        }
        file.write_all(&chunk)
            .map_err(|e| format!("Erro de escrita em disco: {e}"))?;

        downloaded_bytes += chunk.len() as u64;
        let downloaded_mb = ((downloaded_bytes as f64) / (1024.0 * 1024.0) * 10.0).round() / 10.0;
        let percent = if total_bytes > 0 {
            ((downloaded_bytes * 95) / total_bytes).min(95) as u8
        } else {
            50
        };
        if percent >= last_percent + 2 || downloaded_bytes == total_bytes {
            last_percent = percent;
            let _ = progress_tx.send(UpdateProgress {
                stage: "downloading".into(),
                downloaded_mb,
                total_mb,
                percent,
                message: format!(
                    "Baixando DisCrab V2 ({:.1} / {:.1} MB)...",
                    downloaded_mb, total_mb
                ),
            });
        }
    }
    file.flush().map_err(|e| format!("Flush falhou: {e}"))?;
    let _ = file.sync_all();
    drop(file);

    // Reject truncated or empty downloads before touching anything.
    if downloaded_bytes == 0 || (total_bytes > 0 && downloaded_bytes != total_bytes) {
        let _ = std::fs::remove_file(&temp_update_path);
        return Err(format!(
            "Download incompleto ({downloaded_bytes}/{total_bytes} bytes). Tente novamente."
        ));
    }

    let _ = progress_tx.send(UpdateProgress {
        stage: "installing".into(),
        downloaded_mb: total_mb,
        total_mb,
        percent: 98,
        message: "Iniciando atualizador nativo e verificando handoff...".into(),
    });

    // Release any Job Object kill-on-close BEFORE spawning the updater helper.
    on_before_restart();

    #[cfg(windows)]
    {
        let our_pid = std::process::id();
        let ready_file = temp_dir.join(format!("discrab_upd_ready_{our_pid}.flag"));
        let _ = std::fs::remove_file(&ready_file);

        // Layer 1 (Primary): run the freshly downloaded Rust executable itself in `--apply-update` mode.
        // We NEVER exit until the helper confirms startup by writing `ready_file`.
        let mut handoff_ok = false;
        let mut layer1_err = String::new();

        match spawn_native_updater_helper(
            &temp_update_path,
            our_pid,
            &current_exe,
            &backup_old_path,
            &ready_file,
        ) {
            Ok(mut child) => {
                match wait_for_ready_handshake(&mut child, &ready_file, Duration::from_millis(4500))
                {
                    Ok(()) => {
                        handoff_ok = true;
                    }
                    Err(err) => {
                        let _ = child.kill();
                        layer1_err = err;
                    }
                }
            }
            Err(err) => {
                layer1_err = err;
            }
        }

        // Layer 2 (Fallback): fixed PowerShell script (valid Win32 flags, absolute path, ready handshake).
        if !handoff_ok {
            let _ = std::fs::remove_file(&ready_file);
            let script_path = temp_dir.join("discrab_apply_update.ps1");
            let log_path = updater_log_path();
            let script = build_windows_update_ps_script(
                our_pid,
                &temp_update_path.to_string_lossy(),
                &current_exe.to_string_lossy(),
                &backup_old_path.to_string_lossy(),
                &exe_dir.to_string_lossy(),
                &log_path.to_string_lossy(),
                &ready_file.to_string_lossy(),
            );
            std::fs::write(&script_path, script).map_err(|e| {
                format!("Falha ao gravar script fallback ({layer1_err}; io: {e})")
            })?;

            let mut ps_child = spawn_detached_windows_updater(&script_path, &exe_dir)
                .map_err(|e| format!("Atualizador nativo falhou ({layer1_err}) e fallback tambem falhou ({e})"))?;

            if let Err(ps_err) =
                wait_for_ready_handshake(&mut ps_child, &ready_file, Duration::from_millis(5000))
            {
                let _ = ps_child.kill();
                let _ = std::fs::remove_file(&script_path);
                let _ = std::fs::remove_file(&ready_file);
                return Err(format!(
                    "O atualizador nao conseguiu iniciar (antivirus/permissao). Nativo: {layer1_err} | Fallback: {ps_err}. Arquivo baixado salvo em: {}",
                    temp_update_path.display()
                ));
            }
        }
    }

    #[cfg(not(windows))]
    {
        let _ = apply_atomic_exe_swap(&current_exe, &temp_update_path, &backup_old_path);
    }

    let _ = progress_tx.send(UpdateProgress {
        stage: "installing".into(),
        downloaded_mb: total_mb,
        total_mb,
        percent: 100,
        message: "Atualizacao confirmada! Reiniciando DisCrab V2...".into(),
    });

    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(120));
        std::process::exit(0);
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semver_comparison() {
        assert!(is_newer_version("2.0.0", "v2.0.1"));
        assert!(is_newer_version("2.0.0", "2.1.0"));
        assert!(!is_newer_version("2.0.0", "v2.0.0"));
        assert!(!is_newer_version("2.1.0", "v2.0.9"));
    }

    #[test]
    fn test_strip_unc_prefix() {
        assert_eq!(
            strip_unc_prefix(Path::new(r"\\?\C:\Users\Miguel\DisCrabV2.exe")),
            PathBuf::from(r"C:\Users\Miguel\DisCrabV2.exe")
        );
        assert_eq!(
            strip_unc_prefix(Path::new(r"\\?\UNC\server\share\DisCrabV2.exe")),
            PathBuf::from(r"\\server\share\DisCrabV2.exe")
        );
        assert_eq!(
            strip_unc_prefix(Path::new(r"C:\Normal\Path.exe")),
            PathBuf::from(r"C:\Normal\Path.exe")
        );
    }

    #[test]
    fn test_parse_apply_update_args() {
        let args: Vec<String> = [
            "--apply-update",
            "--pid",
            "1234",
            "--target",
            r"C:\Users\João\DisCrabV2.exe",
            "--backup",
            r"C:\Users\João\DisCrabV2.old.exe",
            "--ready-file",
            r"C:\Temp\ready.flag",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();

        assert_eq!(
            parse_apply_update_args(&args),
            Some(NativeUpdaterMode::Apply {
                old_pid: 1234,
                target_exe: PathBuf::from(r"C:\Users\João\DisCrabV2.exe"),
                backup_exe: PathBuf::from(r"C:\Users\João\DisCrabV2.old.exe"),
                ready_file: Some(PathBuf::from(r"C:\Temp\ready.flag")),
            })
        );
    }

    #[test]
    fn test_extract_cleanup_files_from_args() {
        let args: Vec<String> = [
            "--updated",
            "--cleanup-file",
            r"C:\Temp\DisCrabV2.update.exe",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            extract_cleanup_files_from_args(&args),
            vec![PathBuf::from(r"C:\Temp\DisCrabV2.update.exe")]
        );
    }

    #[test]
    fn test_quote_windows_arg() {
        assert_eq!(
            quote_windows_arg(r"C:\Users\João's PC\DisCrab V2.exe"),
            r#""C:\Users\João's PC\DisCrab V2.exe""#
        );
        assert_eq!(quote_windows_arg(r#"a"b\"#), r#""a\"b\\""#);
    }

    #[test]
    fn test_atomic_exe_swap() {
        let temp_dir = std::env::temp_dir().join(format!("discrab_v2_upd_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp_dir);
        let cur = temp_dir.join("DisCrabV2.exe");
        let upd = temp_dir.join("DisCrabV2.update.exe");
        let bak = temp_dir.join("DisCrabV2.old.exe");
        std::fs::write(&cur, b"MZ_OLD").unwrap();
        std::fs::write(&upd, b"MZ_NEW").unwrap();
        assert!(apply_atomic_exe_swap(&cur, &upd, &bak));
        assert_eq!(std::fs::read(&cur).unwrap(), b"MZ_NEW");
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_replace_executable_with_retries_verifies_bytes() {
        let temp_dir =
            std::env::temp_dir().join(format!("discrab_v2_rep_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp_dir);
        let src = temp_dir.join("DisCrabV2.update.exe");
        let dst = temp_dir.join("DisCrabV2.exe");
        let bak = temp_dir.join("DisCrabV2.old.exe");
        let log = temp_dir.join("upd.log");
        std::fs::write(&dst, b"MZ_OLD_V200").unwrap();
        std::fs::write(&src, b"MZ_NEW_V201_BINARY").unwrap();

        replace_executable_with_retries(&src, &dst, &bak, 3, Duration::from_millis(10), &log)
            .unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"MZ_NEW_V201_BINARY");
        assert!(src.exists()); // copy preserves running helper until post-relaunch cleanup
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_ps_update_script_handles_unicode_and_quotes() {
        let script = build_windows_update_ps_script(
            4242,
            r"C:\Users\João's PC\Área de Trabalho\DisCrabV2.update.exe",
            r"C:\Users\João's PC\Área de Trabalho\DisCrabV2-Portable.exe",
            r"C:\Users\João's PC\Área de Trabalho\DisCrabV2.old.exe",
            r"C:\Users\João's PC\Área de Trabalho",
            r"C:\Temp\discrab_updater.log",
            r"C:\Temp\discrab_upd_ready_4242.flag",
        );
        assert!(script.starts_with('\u{FEFF}'));
        assert!(script.contains("João''s PC"));
        assert!(script.contains("WaitForExit(12000)"));
        assert!(script.contains("ArgumentList '--updated'"));
        assert!(script.contains("-Verb RunAs"));
        assert!(script.contains("Set-Content -LiteralPath $rdy -Value 'READY'"));
    }
}
