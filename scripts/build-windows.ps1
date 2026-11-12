# Release build for Windows 11 (spec section 12 / M6). Build ON Windows, not cross-compiled.
# Prerequisites: Rust (MSVC toolchain), Bun, Python 3.12 (x64), WebView2 runtime (ships with Win 11).
#   powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
# Output: src-tauri\target\release\bundle\nsis\Starlink Monitor_<version>_x64-setup.exe
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

# 1. backend virtualenv (backend\.venv, same layout the dev build expects on Windows)
if (-not (Test-Path backend\.venv\Scripts\python.exe)) { py -3.12 -m venv backend\.venv }
$py = "backend\.venv\Scripts\python.exe"
& $py -m pip install -q -r backend\requirements.txt "pyinstaller>=6.10"

# 2. PyInstaller onedir sidecar -> src-tauri\binaries\starlink-backend\
Push-Location backend
Remove-Item -Recurse -Force build, dist -ErrorAction SilentlyContinue
& ..\$py -m PyInstaller --noconfirm --clean --onedir --name starlink-backend --paths . `
    --add-data "..\config\default.toml;config" --collect-data skyfield `
    --collect-submodules app --collect-submodules uvicorn --collect-submodules starlink_grpc `
    --hidden-import aiosqlite --hidden-import sqlalchemy.dialects.sqlite.aiosqlite `
    --noconsole --log-level WARN starlink_backend.py
Pop-Location
Remove-Item -Recurse -Force src-tauri\binaries\starlink-backend -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force src-tauri\binaries | Out-Null
Copy-Item -Recurse backend\dist\starlink-backend src-tauri\binaries\starlink-backend

# 3. Tauri release build (NSIS installer, per-user install)
bun install --frozen-lockfile
bun tauri build --config src-tauri\tauri.bundle.conf.json --bundles nsis
Get-ChildItem src-tauri\target\release\bundle\nsis\*.exe | Format-Table Name, Length

# Validation checklist (spec section 12): firewall prompt (none expected: loopback only),
# tray icon, installer, backend start/stop (Task Manager: starlink-backend.exe exits on Exit),
# dish reachability: Test-NetConnection 192.168.100.1 -Port 9200
