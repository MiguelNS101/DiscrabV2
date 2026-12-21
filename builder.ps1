# ==============================================================================
# DisCrab V2 - One-Click Pure Rust Builder Script (PowerShell)
# Zero Node.js, Zero Tauri, Zero WebView2, Zero cloudflared.exe!
# Compatibilidade: Windows 10 (Build 20348+) e Windows 11 (x64)
# ==============================================================================

[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
try {
    $Host.UI.RawUI.WindowTitle = "DisCrab V2 - 100% Pure Rust Builder"
} catch {}

function Write-Step {
    param([string]$Text)
    Write-Host "`n[+] ========================================================" -ForegroundColor Cyan
    Write-Host "    $Text" -ForegroundColor White
    Write-Host "[+] ========================================================" -ForegroundColor Cyan
}

function Write-Success { param([string]$Text) Write-Host "    [OK] $Text" -ForegroundColor Green }
function Write-Info    { param([string]$Text) Write-Host "    [i] $Text" -ForegroundColor DarkCyan }
function Write-Warn    { param([string]$Text) Write-Host "    [!] $Text" -ForegroundColor Yellow }
function Write-Fatal {
    param([string]$Text)
    Write-Host "    [ERRO CRITICO] $Text" -ForegroundColor Red
    Write-Host "`nProcesso interrompido. Pressione Enter para sair..."
    Read-Host
    Exit 1
}

Clear-Host
Write-Host @"

  ██████╗ ██╗███████╗ ██████╗██████╗  █████╗ ██████╗     ██╗   ██╗██████╗
  ██╔══██╗██║██╔════╝██╔════╝██╔══██╗██╔══██╗██╔══██╗    ██║   ██║╚════██╗
  ██║  ██║██║███████╗██║     ██████╔╝███████║██████╔╝    ██║   ██║ █████╔╝
  ██║  ██║██║╚════██║██║     ██╔══██╗██╔══██║██╔══██╗    ╚██╗ ██╔╝██╔═══╝
  ██████╔╝██║███████║╚██████╗██║  ██║██║  ██║██████╔╝     ╚████╔╝ ███████╗
  ╚═════╝ ╚═╝╚══════╝ ╚═════╝╚═╝  ╚═╝╚═╝  ╚═╝╚═════╝       ╚═══╝  ╚══════╝
       100% RUST RAIZ DESKTOP • EFRAME + WGPU + IROH QUIC + WASAPI
"@ -ForegroundColor Cyan

$RootDir = if ($PSScriptRoot) { $PSScriptRoot } else { (Get-Location).Path }
Set-Location $RootDir
$OutputDir = Join-Path $RootDir "PRONTO_PARA_USAR"

# Fecha instancias em execucao para permitir substituicao limpa
Stop-Process -Name "discrab-v2" -Force -ErrorAction SilentlyContinue
Stop-Process -Name "DisCrabV2-Portable" -Force -ErrorAction SilentlyContinue

# ------------------------------------------------------------------------------
# ETAPA 1: Verificacao do Compilador Rust e Windows SDK
# ------------------------------------------------------------------------------
Write-Step "1/3: Verificando Rust Toolchain (Zero Node.js / Zero WebView2)"

$cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
if ($null -eq $cargoCmd) {
    Write-Warn "Rust/Cargo nao encontrado no PATH."
    Write-Info "Tentando instalar Rustup via winget..."
    try {
        winget install Rustlang.Rustup --silent --accept-package-agreements --accept-source-agreements
        $env:Path = [System.Environment]::GetEnvironmentVariable("Path","Machine") + ";" + [System.Environment]::GetEnvironmentVariable("Path","User")
        Write-Success "Rustup instalado!"
    } catch {
        Write-Fatal "Rust nao esta instalado. Baixe em https://rustup.rs"
    }
} else {
    $rustVer = & rustc --version
    Write-Success "Compilador Rust detectado: $rustVer"
}

# Carrega ambiente Visual Studio MSVC se disponivel
$vsWhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (Test-Path $vsWhere) {
    $vsInstallPath = & $vsWhere -latest -products * -property installationPath
    if ($vsInstallPath) {
        $devShell = Join-Path $vsInstallPath "Common7\Tools\Launch-VsDevShell.ps1"
        if (Test-Path $devShell) {
            try {
                & $devShell -Arch amd64 -HostArch amd64 -SkipAutomaticLocation | Out-Null
                Write-Success "Ambiente MSVC Visual Studio carregado."
            } catch {}
        }
    }
}

# ------------------------------------------------------------------------------
# ETAPA 2: Testes Unitarios & Compilacao Release
# ------------------------------------------------------------------------------
Write-Step "2/3: Rodando Testes Unitarios e Compilando DisCrab V2 (Release LTO)"

Write-Info "Executando cargo test --workspace --lib..."
& cargo test --workspace --lib
if ($LASTEXITCODE -ne 0) {
    Write-Fatal "Um ou mais testes unitarios Rust falharam."
}
Write-Success "Todos os testes unitarios passaram!"

Write-Info "Compilando binario unico otimizado (cargo build --release --bin discrab-v2)..."
& cargo build --release --bin discrab-v2
if ($LASTEXITCODE -ne 0) {
    Write-Fatal "Falha na compilacao do DisCrab V2. Veja o erro do cargo acima."
}
Write-Success "Compilacao Release concluida!"

# ------------------------------------------------------------------------------
# ETAPA 3: Entrega do Binario Portatil Unico
# ------------------------------------------------------------------------------
Write-Step "3/3: Organizando Executavel Unico na Pasta 'PRONTO_PARA_USAR'"

if (-not (Test-Path $OutputDir)) {
    New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null
}

$compiledExe = Join-Path $RootDir "target\release\discrab-v2.exe"
if (-not (Test-Path $compiledExe)) {
    Write-Fatal "Binario nao encontrado em $compiledExe"
}

$destExe = Join-Path $OutputDir "DisCrabV2-Portable.exe"
Copy-Item -Path $compiledExe -Destination $destExe -Force
$sizeMb = [Math]::Round((Get-Item $destExe).Length / 1MB, 2)
Write-Success "Executavel unico gerado: $destExe ($sizeMb MB)"

$readmePath = Join-Path $OutputDir "COMO_USAR.txt"
@"
================================================================================
                    DISCRAB V2 - PRONTO PARA USAR (100% RUST)
================================================================================

Binario standalone unico (~10-18 MB) sem WebView2, sem Node.js e sem cloudflared:
- Rede P2P QUIC nativa (iroh + hole punching + relay automatico embutido)
- Video GPU wgpu com shader WGSL de Brilho/Contraste/Gama/HDMI 16-235
- Captura WGC nativa + Webcams/Placas HDMI (nokhwa)
- Isolamento de Audio WASAPI Process Loopback (Zero Eco do Discord)
- Janelas Pop-Out nativas do Windows + Modo Anti-Tela Preta DWM

COMO USAR:
1. Abra 'DisCrabV2-Portable.exe'.
2. Digite seu apelido e crie/entre em uma Sala Fixa (Nome + Senha) ou cole um
   convite DC2 com Ctrl+V.
3. Clique em 'Copiar Convite' para chamar seus amigos.
4. Transmita sua tela, janela ou placa HDMI com audio isolado WASAPI!
================================================================================
"@ | Set-Content -Path $readmePath -Encoding UTF8

Write-Host "`n================================================================================" -ForegroundColor Green
Write-Host " [SUCESSO TOTAL] DISCRAB V2 PRONTO EM: $OutputDir ($sizeMb MB)" -ForegroundColor Green
Write-Host "================================================================================" -ForegroundColor Green

try { Invoke-Item $OutputDir } catch { Start-Process explorer.exe -ArgumentList "`"$OutputDir`"" }
Write-Host "Pressione qualquer tecla para fechar..."
$null = $Host.UI.RawUI.ReadKey("NoEcho,IncludeKeyDown")
