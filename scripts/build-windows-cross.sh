#!/bin/bash
# Windows installer cross-compiled on Linux - run on the HOST (no Windows machine / CI needed).
#   Once: distrobox enter starlink-dev -- scripts/windows-cross-setup.sh ; ios-dev box: apt install nsis
#   Output: dist-windows/starlink-monitor_<v>_x64-setup.exe
# The app is compiled in starlink-dev (cargo-xwin, MSVC target); the installer is then rebuilt with
# Ubuntu's makensis (ios-dev box). Fedora's makensis is compiled with NSIS_MAX_STRLEN=8192 + logging,
# so its section records do not match standard x86 stubs: the installer shows its pages, reports
# "Space required: 0.0 KB", exits 0 and installs NOTHING. Never ship a Fedora-makensis installer.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
V=$(python3 -c "import json; print(json.load(open('$ROOT/src-tauri/tauri.conf.json'))['version'])")
NSI_DIR=$ROOT/src-tauri/target/x86_64-pc-windows-msvc/release/nsis/x64
OUT=$ROOT/dist-windows/starlink-monitor_${V}_x64-setup.exe

distrobox enter starlink-dev -- bash -c "
  set -euo pipefail
  export PATH=/usr/bin:\$HOME/.bun/bin:\$HOME/.cargo/bin:\$PATH XWIN_CACHE_DIR=\$HOME/.cache/cargo-xwin
  cd '$ROOT'
  (cd core && cargo test --release -q 2>&1 | grep -E 'test result|FAILED' | head -3)
  bun tauri build --runner cargo-xwin --target x86_64-pc-windows-msvc --config src-tauri/tauri.bundle.conf.json --bundles nsis 2>&1 \
    | grep -E '^error|Finished|Running makensis' | head -20" 2>&1 | grep -aE 'test result|FAILED|^error|Finished|makensis' || true

rm -f "$NSI_DIR/nsis-output.exe"
distrobox enter ios-dev -- bash -c "cd '$NSI_DIR' && makensis -V2 -INPUTCHARSET UTF8 -OUTPUTCHARSET UTF8 installer.nsi" 2>&1 | grep -aE 'Error|error|Output:|Total size' | head -10 || true
[ -s "$NSI_DIR/nsis-output.exe" ] || { echo "makensis (ios-dev) produced nothing"; exit 1; }
mkdir -p "$ROOT/dist-windows"
cp "$NSI_DIR/nsis-output.exe" "$OUT"
stat -c '%s %n' "$OUT"
