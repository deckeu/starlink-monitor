#!/usr/bin/env bash
# Package the Python backend as a self-contained PyInstaller --onedir folder (spec section 12)
# and stage it where the Tauri bundle picks it up (src-tauri/binaries/starlink-backend/).
#
# Why onedir + bundle resources instead of a single externalBin: an onedir build starts
# instantly (no per-launch unpacking of ~100 MB to /tmp) and Tauri's externalBin only takes a
# single executable. The Rust supervisor (backend.rs) finds it in the app's resource dir.
#
# Linux: run inside the starlink-dev distrobox.  Windows: scripts/build-windows.ps1.
set -euo pipefail
cd "$(dirname "$0")/../backend"
PY=.venv/bin/python
$PY -m pip install -q "pyinstaller>=6.10"
../scripts/generate-protobuf.sh >/dev/null       # bindings are not committed
rm -rf build dist
$PY -m PyInstaller --noconfirm --clean --onedir --name starlink-backend \
  --paths . \
  --add-data "../config/default.toml:config" \
  --add-data "../src-tauri/icons/128x128.png:src-tauri/icons" \
  --collect-data skyfield \
  --collect-submodules app \
  --collect-submodules uvicorn \
  --collect-submodules websockets \
  --collect-submodules starlink_grpc \
  --hidden-import aiosqlite --hidden-import sqlalchemy.dialects.sqlite.aiosqlite \
  --log-level WARN \
  starlink_backend.py
OUT=../src-tauri/binaries/starlink-backend
rm -rf "$OUT"; mkdir -p "$(dirname "$OUT")"
cp -a dist/starlink-backend "$OUT"
du -sh "$OUT" | sed 's/^/backend sidecar: /'
# smoke test: the frozen backend must start, print its READY line and stop on SIGTERM
SMOKE=$(mktemp -d)
STARLINK_MONITOR_DATA_DIR=$SMOKE STARLINK_MONITOR_CONFIG=$SMOKE/none.toml STARLINK_MONITOR_TOKEN=smoke \
  "$OUT/starlink-backend" >"$SMOKE/out.log" 2>&1 &
PID=$!
for _ in $(seq 1 300); do grep -q STARLINK_BACKEND_READY "$SMOKE/out.log" && break; kill -0 $PID 2>/dev/null || break; sleep 0.1; done
if grep -q STARLINK_BACKEND_READY "$SMOKE/out.log"; then
  echo "smoke test: READY ok ($(grep -o 'READY.*' "$SMOKE/out.log" | head -1))"
  # the panel's live connection: WebSocket upgrade + first message
  PORT=$(grep -o 'READY.*' "$SMOKE/out.log" | head -1 | sed 's/.*"port": *\([0-9]*\).*/\1/')
  $PY - "$PORT" <<'PY' || { echo "smoke test FAILED: WebSocket"; kill $PID; exit 1; }
import asyncio, sys, websockets
async def main():
    async with websockets.connect(f"ws://127.0.0.1:{sys.argv[1]}/ws/telemetry?token=smoke") as ws:
        m = await asyncio.wait_for(ws.recv(), 15)
        print(f"smoke test: WebSocket ok, first message {len(m)} bytes")
asyncio.run(main())
PY
  kill -TERM $PID; wait $PID 2>/dev/null || true
  grep -q "stopped cleanly" "$SMOKE/logs/backend.log" && echo "smoke test: clean stop ok"
else
  echo "smoke test FAILED:"; tail -30 "$SMOKE/out.log"; kill $PID 2>/dev/null; exit 1
fi
