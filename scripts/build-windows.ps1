# Release build for Windows 11 (spec section 12 / M6). Build ON Windows, not cross-compiled.
# Prerequisites: Rust (MSVC toolchain), Bun, WebView2 runtime (ships with Win 11). No Python.
#   powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
# Output: src-tauri\target\release\bundle\nsis\Starlink Monitor_<version>_x64-setup.exe
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")
function Check($what) { if ($LASTEXITCODE -ne 0) { throw "$what failed (exit $LASTEXITCODE)" } }

# 1. Rust backend (core\, linked into the app). Tests, then a standalone smoke test of the same
#    library on Windows: READY handshake, /health, live WebSocket, graceful /api/shutdown.
Push-Location core
cargo test --release -q; Check "core tests"
cargo build --release -q --bin starlink-core; Check "core build"
Pop-Location

# smoke test of the backend on Windows: READY handshake, then the graceful shutdown
# request the desktop shell uses on Exit (Windows has no SIGTERM) must stop it cleanly
$smoke = Join-Path $env:TEMP "starlink-smoke-$PID"; New-Item -ItemType Directory -Force $smoke | Out-Null
$env:STARLINK_MONITOR_DATA_DIR = $smoke; $env:STARLINK_MONITOR_CONFIG = "$smoke\none.toml"; $env:STARLINK_MONITOR_TOKEN = "smoke"
$p = Start-Process -FilePath core\target\release\starlink-core.exe -PassThru -NoNewWindow `
    -RedirectStandardOutput "$smoke\out.log" -RedirectStandardError "$smoke\err.log"
$port = $null
for ($i = 0; $i -lt 300 -and -not $port; $i++) {
    Start-Sleep -Milliseconds 100
    $line = Get-Content "$smoke\out.log" -ErrorAction SilentlyContinue | Select-String "STARLINK_BACKEND_READY" | Select-Object -First 1
    if ($line) { $port = ($line.Line.Substring(23) | ConvertFrom-Json).port }
    if ($p.HasExited) { break }
}
if (-not $port) { Get-Content "$smoke\err.log" -Tail 40; throw "smoke test: backend did not become ready" }
Write-Host "smoke test: READY on port $port"
$h = @{ Authorization = "Bearer smoke" }
$health = Invoke-RestMethod "http://127.0.0.1:$port/health" -Headers $h
Write-Host "smoke test: /health status=$($health.status) version=$($health.version)"
# live telemetry WebSocket (the panel's connection): must upgrade and deliver a message
$ws = New-Object System.Net.WebSockets.ClientWebSocket
$ws.ConnectAsync([Uri]"ws://127.0.0.1:$port/ws/telemetry?token=smoke", [Threading.CancellationToken]::None).Wait(10000) | Out-Null
if ($ws.State -ne "Open") { throw "smoke test: WebSocket /ws/telemetry did not open (state $($ws.State))" }
$buf = New-Object byte[] 65536
$rx = $ws.ReceiveAsync([ArraySegment[byte]]::new($buf), [Threading.CancellationToken]::None)
if (-not $rx.Wait(15000) -or $rx.Result.Count -le 0) { throw "smoke test: no WebSocket message within 15 s" }
Write-Host "smoke test: WebSocket open, first message $($rx.Result.Count) bytes"
$ws.Abort()
Invoke-RestMethod -Method Post "http://127.0.0.1:$port/api/shutdown" -Headers $h | Out-Null
if (-not $p.WaitForExit(15000)) { $p.Kill(); throw "smoke test: backend did not stop after /api/shutdown" }
if (-not (Select-String -Path "$smoke\logs\backend.log" -Pattern "stopped cleanly" -Quiet)) { throw "smoke test: no clean stop in backend.log" }
Write-Host "smoke test: graceful shutdown ok"
Remove-Item Env:STARLINK_MONITOR_DATA_DIR, Env:STARLINK_MONITOR_CONFIG, Env:STARLINK_MONITOR_TOKEN

# 2. Tauri release build (NSIS installer, per-user install)
bun install --frozen-lockfile; Check "bun install"
bun tauri build --config src-tauri\tauri.bundle.conf.json --bundles nsis; Check "tauri build"
Get-ChildItem src-tauri\target\release\bundle\nsis\*.exe | Format-Table Name, Length

# Validation checklist (spec section 12): firewall prompt (none expected: loopback only),
# tray icon, installer, backend in-process (no separate backend process),
# dish reachability: Test-NetConnection 192.168.100.1 -Port 9200
