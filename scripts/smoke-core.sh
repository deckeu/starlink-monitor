#!/usr/bin/env bash
# Smoke test of the Rust backend as a standalone process (same library the app links in):
# READY handshake, /health, live WebSocket message, graceful /api/shutdown. Throwaway data dir.
set -euo pipefail
cd "$(dirname "$0")/../core"
cargo build --release -q --bin starlink-core
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
printf '[notifications]\ndesktop = false\n' > "$T/config.toml"
STARLINK_MONITOR_DATA_DIR=$T STARLINK_MONITOR_CONFIG=$T/config.toml STARLINK_MONITOR_TOKEN=smoke \
  target/release/starlink-core > "$T/out" 2> "$T/err" &
P=$!
for _ in $(seq 1 100); do grep -q STARLINK_BACKEND_READY "$T/out" 2>/dev/null && break; sleep 0.1; done
PORT=$(grep -o '"port":[0-9]*' "$T/out" | cut -d: -f2)
[ -n "$PORT" ] || { tail -20 "$T/err"; echo "smoke: backend not ready"; exit 1; }
curl -sf -H 'Authorization: Bearer smoke' "http://127.0.0.1:$PORT/health" | grep -q '"status":"ok"' || { echo "smoke: /health failed"; exit 1; }
python3 - "$PORT" <<'E'
import base64, os, socket, sys
s = socket.create_connection(("127.0.0.1", int(sys.argv[1])), 5); s.settimeout(15)
k = base64.b64encode(os.urandom(16)).decode()
s.sendall(f"GET /ws/telemetry?token=smoke HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {k}\r\nSec-WebSocket-Version: 13\r\n\r\n".encode())
d = b""
while b"\r\n\r\n" not in d: d += s.recv(4096)
assert d.startswith(b"HTTP/1.1 101"), d[:40]
rest = d.split(b"\r\n\r\n", 1)[1]
while len(rest) < 2: rest += s.recv(4096)
assert rest[0] & 0x0f == 1, "expected a text frame"
print("smoke: WebSocket open, first frame received")
E
curl -sf -X POST -H 'Authorization: Bearer smoke' "http://127.0.0.1:$PORT/api/shutdown" > /dev/null
for _ in $(seq 1 100); do kill -0 $P 2>/dev/null || break; sleep 0.1; done
! kill -0 $P 2>/dev/null || { kill $P; echo "smoke: no exit after /api/shutdown"; exit 1; }
grep -q "stopped cleanly" "$T/logs/backend.log" || { echo "smoke: no clean stop logged"; exit 1; }
echo "smoke: ok (port $PORT, graceful shutdown)"
