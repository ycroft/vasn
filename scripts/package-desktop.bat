@echo off
setlocal EnableExtensions

rem Package VASN Studio Windows installer (.msi by default) using Tauri v2 CLI.
rem Usage:
rem   scripts\package-desktop.bat             Build Windows .msi installer
rem   scripts\package-desktop.bat nsis        Build NSIS .exe setup installer
rem   scripts\package-desktop.bat msi,nsis    Build both .msi and NSIS .exe installers

if /I "%~1"=="-h" goto :usage
if /I "%~1"=="--help" goto :usage
if /I "%~1"=="help" goto :usage

set "BUNDLES=%~1"
if "%BUNDLES%"=="" set "BUNDLES=msi"

set "SCRIPT_DIR=%~dp0"
for %%I in ("%SCRIPT_DIR%..") do set "ROOT_DIR=%%~fI"
set "DESKTOP_DIR=%ROOT_DIR%\vasn-desktop"
set "BUNDLE_DIR=%DESKTOP_DIR%\src-tauri\target\release\bundle"

where cargo >nul 2>&1
if errorlevel 1 goto :no_cargo
where npm >nul 2>&1
if errorlevel 1 goto :no_npm

if exist "%DESKTOP_DIR%\node_modules" goto :build_frontend
echo [vasn] Installing frontend dependencies...
pushd "%DESKTOP_DIR%"
call npm install
set "RC=%ERRORLEVEL%"
popd
if not "%RC%"=="0" goto :fail

:build_frontend
echo [vasn] Building frontend bundle -^> vasn-desktop\dist ...
pushd "%DESKTOP_DIR%"
call npm run build
set "RC=%ERRORLEVEL%"
popd
if not "%RC%"=="0" goto :fail

echo [vasn] Packaging VASN Studio Windows installer (bundles: %BUNDLES%)...
echo [vasn] Note: On first MSI run, Tauri automatically caches WiX Toolset in %%LOCALAPPDATA%%\tauri.
pushd "%DESKTOP_DIR%"
where cargo-tauri >nul 2>&1
if errorlevel 1 goto :use_npx_tauri
cargo tauri build --bundles %BUNDLES% --features custom-protocol --ci
set "RC=%ERRORLEVEL%"
goto :after_bundle

:use_npx_tauri
call npx --yes @tauri-apps/cli@^2 build --bundles %BUNDLES% --features custom-protocol --ci
set "RC=%ERRORLEVEL%"

:after_bundle
popd
if not "%RC%"=="0" goto :fail

echo.
echo [vasn] Packaging complete! Output directory: "%BUNDLE_DIR%"
if exist "%BUNDLE_DIR%\msi" (
    echo [vasn] MSI installer^(s^):
    dir /b /s "%BUNDLE_DIR%\msi\*.msi" 2>nul
)
if exist "%BUNDLE_DIR%\nsis" (
    echo [vasn] NSIS installer^(s^):
    dir /b /s "%BUNDLE_DIR%\nsis\*.exe" 2>nul
)
exit /b 0

:no_cargo
echo [vasn] ERROR: cargo not found in PATH. Please install Rust via https://rustup.rs/
goto :fail

:no_npm
echo [vasn] ERROR: npm not found in PATH. Please install Node.js 18+ from https://nodejs.org/
goto :fail

:usage
echo Usage: scripts\package-desktop.bat [BUNDLES]
echo.
echo Arguments:
echo   BUNDLES   Comma-separated Windows bundle targets (default: msi).
echo             Examples: msi, nsis, msi,nsis
echo.
echo Output:
echo   vasn-desktop\src-tauri\target\release\bundle\msi\*.msi
exit /b 0

:fail
echo [vasn] Packaging failed.
exit /b 1
