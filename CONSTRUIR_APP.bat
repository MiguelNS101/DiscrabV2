@echo off
setlocal
cd /d "%~dp0"
cls
echo ====================================================================
echo   DISCRAB V2 - CONSTRUTOR 100%% RUST ONE-CLICK (WINDOWS x64)
echo   Zero Node.js • Zero Tauri • Zero WebView2 • Zero Cloudflared
echo ====================================================================
echo.
echo [1/3] Verificando PowerShell no sistema...
where powershell.exe >nul 2>&1
if %ERRORLEVEL% NEQ 0 (
    echo [ERRO] PowerShell nao foi localizado no Windows PATH.
    pause
    exit /b 1
)

echo [2/3] Encerrando instancias antigas e preparando ambiente MSVC...
taskkill /F /IM discrab-v2.exe /T >nul 2>&1
taskkill /F /IM DisCrabV2-Portable.exe /T >nul 2>&1

if exist "%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" (
    for /f "usebackq tokens=*" %%i in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -property installationPath`) do (
        if exist "%%i\VC\Auxiliary\Build\vcvars64.bat" (
            call "%%i\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1
        )
    )
)

echo [3/3] Iniciando construtor Rust (builder.ps1)...
echo.
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0builder.ps1"

if %ERRORLEVEL% NEQ 0 (
    echo.
    echo [ERRO] O processo foi encerrado com codigo de erro %ERRORLEVEL%.
    pause
    exit /b %ERRORLEVEL%
)

echo.
echo [SUCESSO] DisCrab V2 compilado! Verifique a pasta 'PRONTO_PARA_USAR'.
pause
