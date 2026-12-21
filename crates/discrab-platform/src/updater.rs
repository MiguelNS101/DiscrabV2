//! Auto-Atualizador Nativo do DisCrab V2 (GitHub Releases -> Swap Atômico de .exe Portátil)
//! Totalmente desacoplado de Tauri — comunica progresso via `tokio::sync::mpsc`.

use discrab_core::{APP_VERSION, FIXED_GITHUB_REPO};
use futures_lite::StreamExt;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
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

pub fn cleanup_old_executable() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(1200));
        if let Ok(current_exe) = std::env::current_exe() {
            let parent = current_exe.parent().unwrap_or(Path::new("."));
            let stem = current_exe
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("DisCrabV2");

            let candidates = [
                parent.join(format!("{}.old.exe", stem)),
                parent.join(format!("{}.update.tmp", stem)),
                parent.join(format!("{}.update.exe", stem)),
                parent.join("DisCrabV2.old.exe"),
                parent.join("DisCrab.old.exe"),
                std::env::temp_dir().join("discrab_apply_update.cmd"),
                std::env::temp_dir().join("discrab_apply_update.ps1"),
            ];
            for file in candidates {
                if file.exists() {
                    let _ = std::fs::remove_file(&file);
                }
            }
        }
    });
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

/// Builds a Unicode-safe PowerShell updater script (written with UTF-8 BOM) that:
/// 1. Waits deterministically via kernel handle for `old_pid` to exit completely (preventing port 45790 single-instance races)
/// 2. Retries file replacement up to 12 times (survives Windows Defender scan locks & cross-drive `%TEMP%` moves)
/// 3. Falls back to `-Verb RunAs` UAC elevation if installed in a protected folder like `Program Files`
/// 4. Rolls back `backup_old` -> `current_exe` if replacement somehow left `current_exe` missing
/// 5. Relaunches the updated executable with `--updated` and cleans up temporary files
pub fn build_windows_update_ps_script(
    old_pid: u32,
    temp_update_str: &str,
    current_exe_str: &str,
    backup_old_str: &str,
    exe_dir_str: &str,
    log_path_str: &str,
) -> String {
    let tmp_q = ps_single_quote(temp_update_str);
    let dst_q = ps_single_quote(current_exe_str);
    let bak_q = ps_single_quote(backup_old_str);
    let dir_q = ps_single_quote(exe_dir_str);
    let log_q = ps_single_quote(log_path_str);

    format!(
        "\u{FEFF}$ErrorActionPreference = 'SilentlyContinue'\r\n\
         $oldPid = {old_pid}\r\n\
         $tmp = {tmp_q}\r\n\
         $dst = {dst_q}\r\n\
         $bak = {bak_q}\r\n\
         $dir = {dir_q}\r\n\
         $log = {log_q}\r\n\
         function Log([string]$m) {{\r\n\
           try {{ Add-Content -LiteralPath $log -Value \"$(Get-Date -Format 'HH:mm:ss.fff') $m\" -Encoding UTF8 }} catch {{}}\r\n\
         }}\r\n\
         try {{ Set-Content -LiteralPath $log -Value \"=== DisCrab V2 Updater (PID $oldPid) ===\" -Encoding UTF8 }} catch {{}}\r\n\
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
         # 2. If in-process swap did not complete (cross-drive TEMP, Defender lock, or UAC folder), replace now\r\n\
         if (Test-Path -LiteralPath $tmp) {{\r\n\
           Log 'Arquivo temporario ainda presente; aplicando substituicao...'\r\n\
           $replaced = $false\r\n\
           for ($i = 1; $i -le 12; $i++) {{\r\n\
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
                 Start-Sleep -Milliseconds 500\r\n\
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

#[cfg(windows)]
fn spawn_detached_windows_updater(script_path: &Path, exe_dir: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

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

    // Tier 1: detached + breakaway from our Job Object (when parent job permits breakaway)
    let flags_with_breakaway =
        CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB;
    if std::process::Command::new("powershell.exe")
        .args(ps_args)
        .current_dir(exe_dir)
        .creation_flags(flags_with_breakaway)
        .spawn()
        .is_ok()
    {
        return Ok(());
    }

    // Tier 2: retry WITHOUT CREATE_BREAKAWAY_FROM_JOB (fixes ERROR_ACCESS_DENIED when launched
    // from Explorer/Steam/Discord inside a restricted parent Job; safe because we already called
    // disable_job_kill_on_close() on our own Job Object).
    let flags_no_breakaway = CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    std::process::Command::new("powershell.exe")
        .args(ps_args)
        .current_dir(exe_dir)
        .creation_flags(flags_no_breakaway)
        .spawn()
        .map(|_| ())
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
        .timeout(std::time::Duration::from_secs(15))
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
    let current_exe: PathBuf = std::env::current_exe()
        .map_err(|e| format!("Executável atual não localizado: {e}"))?;
    let exe_dir = current_exe
        .parent()
        .ok_or_else(|| "Diretório do executável inválido.".to_string())?;
    let stem = current_exe
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("DisCrabV2");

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
        .connect_timeout(std::time::Duration::from_secs(15))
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
            temp_update_path = std::env::temp_dir().join(format!("{}.update.exe", stem));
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
        file.write_all(&chunk).map_err(|e| {
            format!("Erro de escrita em disco: {e}")
        })?;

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
                message: format!("Baixando DisCrab V2 ({:.1} / {:.1} MB)...", downloaded_mb, total_mb),
            });
        }
    }
    file.flush().map_err(|e| format!("Flush falhou: {e}"))?;
    let _ = file.sync_all();
    drop(file);

    // Reject truncated or empty downloads before touching the installed executable.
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
        percent: 100,
        message: "Aplicando atualização e reiniciando...".into(),
    });

    // Release our Job Object kill-on-close BEFORE spawning the relauncher helper.
    on_before_restart();
    #[allow(unused_variables)]
    let swapped_in_process = apply_atomic_exe_swap(&current_exe, &temp_update_path, &backup_old_path);

    #[cfg(windows)]
    {
        let script_path = std::env::temp_dir().join("discrab_apply_update.ps1");
        let log_path = std::env::temp_dir().join("discrab_updater.log");
        let script = build_windows_update_ps_script(
            std::process::id(),
            &temp_update_path.to_string_lossy(),
            &current_exe.to_string_lossy(),
            &backup_old_path.to_string_lossy(),
            &exe_dir.to_string_lossy(),
            &log_path.to_string_lossy(),
        );
        if let Err(e) = std::fs::write(&script_path, script) {
            if swapped_in_process {
                let _ = std::fs::rename(&current_exe, &temp_update_path);
                let _ = std::fs::rename(&backup_old_path, &current_exe);
            }
            return Err(format!("Falha ao gravar script de atualizacao: {e}"));
        }

        if let Err(err) = spawn_detached_windows_updater(&script_path, exe_dir) {
            if swapped_in_process {
                let _ = std::fs::rename(&current_exe, &temp_update_path);
                let _ = std::fs::rename(&backup_old_path, &current_exe);
            }
            return Err(err);
        }
    }

    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(150));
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
    fn test_ps_update_script_handles_unicode_and_quotes() {
        let script = build_windows_update_ps_script(
            4242,
            r"C:\Users\João's PC\Área de Trabalho\DisCrabV2.update.exe",
            r"C:\Users\João's PC\Área de Trabalho\DisCrabV2-Portable.exe",
            r"C:\Users\João's PC\Área de Trabalho\DisCrabV2.old.exe",
            r"C:\Users\João's PC\Área de Trabalho",
            r"C:\Temp\discrab_updater.log",
        );
        assert!(script.starts_with('\u{FEFF}'));
        assert!(script.contains("João''s PC"));
        assert!(script.contains("WaitForExit(12000)"));
        assert!(script.contains("ArgumentList '--updated'"));
        assert!(script.contains("-Verb RunAs"));
    }
}
