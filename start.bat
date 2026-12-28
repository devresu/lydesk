@echo off
setlocal enabledelayedexpansion
title LyDesk Launcher
cd /d "%~dp0"

:menu
cls
echo.
echo   ==========================================
echo                    LYDESK
echo     Ultra-fast Peer-to-Peer Remote Desktop
echo   ==========================================
echo.
echo     [1] Run Dev (Tauri Hot Reload)
echo     [2] Build Production (.exe + Installer)
echo     [3] Run Relay Server (lydesk-relay)
echo     [4] Install / Update Dependencies
echo     [5] Run Tests (cargo test)
echo     [6] Clean Build Artifacts
echo     [0] Exit
echo.
set /p choice="  Select an option: "

if "%choice%"=="1" goto dev
if "%choice%"=="2" goto build
if "%choice%"=="3" goto relay
if "%choice%"=="4" goto deps
if "%choice%"=="5" goto test
if "%choice%"=="6" goto clean
if "%choice%"=="0" goto end
goto menu

:dev
echo.
echo   Starting LyDesk in development mode...
call npm run tauri dev
pause
goto menu

:build
echo.
echo   Building LyDesk production release...
call npm run tauri build
if errorlevel 1 (
    echo.
    echo   Build failed. Check output above.
) else (
    echo.
    echo   Build complete!
    echo   Portable EXE: target\release\lydesk.exe
    echo   Installers:   target\release\bundle\
    cargo build --release -p lydesk-relay
    echo   Relay EXE:    target\release\lydesk-relay.exe
)
pause
goto menu

:relay
echo.
echo   Starting LyDesk Relay Server on 0.0.0.0:47922 (health http://127.0.0.1:47923)...
echo   Press Ctrl+C to stop.
cargo run --release -p lydesk-relay -- --bind 0.0.0.0:47922 --health-bind 127.0.0.1:47923
pause
goto menu

:deps
echo.
echo   Installing npm dependencies...
call npm install
echo.
echo   Fetching Rust crates...
cargo fetch
echo.
echo   Done!
pause
goto menu

:test
echo.
echo   Running Rust test suite...
cargo test --workspace
echo.
echo   Type-checking frontend...
call npx tsc --noEmit
pause
goto menu

:clean
echo.
echo   Cleaning dist and target artifacts...
if exist dist rmdir /s /q dist
if exist dist-release rmdir /s /q dist-release
cargo clean
echo   Cleaned.
pause
goto menu

:end
exit /b 0
