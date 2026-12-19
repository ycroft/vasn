@echo off
setlocal EnableExtensions

rem One-click local launcher for VASN Studio (Windows CMD / double-click).
rem Usage:
rem   scripts\start-desktop.bat           Build frontend & launch standalone Tauri desktop app
rem   scripts\start-desktop.bat fast      Launch existing release .exe immediately (builds if missing)
rem   scripts\start-desktop.bat web       Build frontend & launch local HTTP bridge on http://127.0.0.1:1421
rem   scripts\start-desktop.bat dev       Start Vite dev server (1420) + Tauri dev window (hot reload)

set "SCRIPT_DIR=%~dp0"
for %%I in ("%SCRIPT_DIR%..") do set "ROOT_DIR=%%~fI"
set "DESKTOP_DIR=%ROOT_DIR%\vasn-desktop"
set "TAURI_DIR=%DESKTOP_DIR%\src-tauri"
set "RELEASE_BIN=%TAURI_DIR%\target\release\vasn-desktop.exe"

set "MODE=%~1"
if "%MODE%"=="" set "MODE=native"
if /I "%MODE%"=="--native" set "MODE=native"
if /I "%MODE%"=="--fast" set "MODE=fast"
if /I "%MODE%"=="--web" set "MODE=web"
if /I "%MODE%"=="--dev" set "MODE=dev"
if /I "%MODE%"=="-h" goto :usage
if /I "%MODE%"=="--help" goto :usage
if /I "%MODE%"=="help" goto :usage

if /I not "%MODE%"=="fast" goto :check_tools
if not exist "%RELEASE_BIN%" goto :fast_fallback
echo [vasn] Launching cached release binary: "%RELEASE_BIN%"
"%RELEASE_BIN%"
exit /b %ERRORLEVEL%

:fast_fallback
set "MODE=native"

:check_tools
where cargo >nul 2>&1
if errorlevel 1 goto :no_cargo
where npm >nul 2>&1
if errorlevel 1 goto :no_npm

if /I "%MODE%"=="native" goto :run_native
if /I "%MODE%"=="web" goto :run_web
if /I "%MODE%"=="dev" goto :run_dev

echo [vasn] ERROR: Unknown mode "%MODE%".
goto :usage

:no_cargo
echo [vasn] ERROR: cargo not found in PATH. Please install Rust via https://rustup.rs/
goto :fail

:no_npm
echo [vasn] ERROR: npm not found in PATH. Please install Node.js 18+ from https://nodejs.org/
goto :fail

:ensure_frontend_deps
if exist "%DESKTOP_DIR%\node_modules" exit /b 0
echo [vasn] Installing frontend dependencies...
pushd "%DESKTOP_DIR%"
call npm install
set "RC=%ERRORLEVEL%"
popd
exit /b %RC%

:build_frontend
call :ensure_frontend_deps
if errorlevel 1 exit /b 1
echo [vasn] Building frontend bundle -^> vasn-desktop\dist ...
pushd "%DESKTOP_DIR%"
call npm run build
set "RC=%ERRORLEVEL%"
popd
exit /b %RC%

:run_native
call :build_frontend
if errorlevel 1 goto :fail
echo [vasn] Launching VASN Studio (standalone custom-protocol release build)...
pushd "%TAURI_DIR%"
cargo run --release --features custom-protocol --bin vasn-desktop
set "RC=%ERRORLEVEL%"
popd
if not "%RC%"=="0" goto :fail
exit /b 0

:run_web
call :build_frontend
if errorlevel 1 goto :fail
set "PORT=%VASN_WEB_PORT%"
if "%PORT%"=="" set "PORT=1421"
echo [vasn] Starting VASN Studio loopback web bridge on http://127.0.0.1:%PORT%/
echo [vasn] Open http://127.0.0.1:%PORT%/ in your browser.
pushd "%TAURI_DIR%"
cargo run --release --bin vasn_web_bridge -- --port %PORT% --dist ..\dist %VASN_BRIDGE_ARGS%
set "RC=%ERRORLEVEL%"
popd
if not "%RC%"=="0" goto :fail
exit /b 0

:run_dev
call :ensure_frontend_deps
if errorlevel 1 goto :fail
echo [vasn] Starting Vite dev server in a separate window on http://127.0.0.1:1420 ...
start "VASN Vite Dev Server" /D "%DESKTOP_DIR%" cmd /k "npm run dev"
echo [vasn] Waiting 3 seconds for Vite dev server...
timeout /t 3 /nobreak >nul
echo [vasn] Launching VASN Studio in Tauri dev mode...
pushd "%TAURI_DIR%"
cargo run --bin vasn-desktop
set "RC=%ERRORLEVEL%"
popd
if not "%RC%"=="0" goto :fail
exit /b 0

:usage
echo Usage: scripts\start-desktop.bat [native^|fast^|web^|dev]
echo.
echo Modes:
echo   native (default)  Build frontend (dist\) and launch standalone Tauri v2 desktop app.
echo   fast              Launch existing release .exe without rebuilding (builds once if missing).
echo   web               Build frontend (dist\) and launch loopback web bridge at http://127.0.0.1:1421.
echo   dev               Start Vite dev server (127.0.0.1:1420) + Tauri dev window for hot reload.
exit /b 0

:fail
echo [vasn] Launch failed.
exit /b 1
