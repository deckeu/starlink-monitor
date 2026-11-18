#!/usr/bin/env bash
# M5 acceptance check, off-screen: "collection continues while minimized; explicit exit shuts
# down cleanly".  Usage: scripts/headless-session.sh scripts/test-lifecycle-headless.sh OUTDIR
#  1. start the app (throwaway data dir), let it collect, hide the panel (Esc)
#  2. while hidden: database rows must keep growing, backend must stay alive
#  3. explicit Exit (header power button + confirm): app and backend must exit, the backend
#     must log a clean stop, and the database must pass an integrity check
set -uo pipefail
OUT=${1:-$TMPDIR/lifecycle-test}; mkdir -p "$OUT/data"
cd "$(dirname "$0")/.."
export STARLINK_MONITOR_DATA_DIR="$OUT/data" STARLINK_MONITOR_CONFIG="$OUT/config.toml" XDG_CONFIG_HOME="$OUT/xdg" XDG_DATA_HOME="$OUT/xdgdata"
cp ~/.local/share/starlink-monitor/omm_cache.json "$OUT/data/" 2>/dev/null
grep -A4 '^\[location\]' ~/.config/starlink-monitor/config.toml > "$OUT/config.toml"
printf '\n[network]\npoll_interval_seconds = 2\n[dish]\npersist_interval_seconds = 5\n' >> "$OUT/config.toml"
PY=backend/.venv/bin/python
rows() { $PY - "$DB" <<'E'
import sqlite3, sys
c = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
print(sum(c.execute(f"select count(*) from {t}").fetchone()[0] for t in ("network_metrics", "dish_metrics", "dish_events")))
E
}
fail=0; check() { if eval "$2"; then echo "PASS  $1"; else echo "FAIL  $1"; fail=1; fi; }

src-tauri/target/debug/starlink-monitor >"$OUT/app.log" 2>&1 &
APP=$!
for _ in $(seq 1 150); do win=$(xdotool search --name '^Starlink Monitor$' 2>/dev/null | head -1); [ -n "$win" ] && break; sleep 0.1; done
sleep 6
DB=$(ls "$OUT/data/"*.db 2>/dev/null | head -1); [ -n "$DB" ] || { echo "no database in $OUT/data"; exit 1; }
px=$(xwininfo -id "$win" | awk '/Absolute upper-left X/{print $NF}')
# focus the webview (click the header title), then Esc = hide panel
xdotool mousemove $((px + 140)) 22 click 1; sleep 0.3; xdotool key --clearmodifiers Escape; sleep 1.5
state=$(xwininfo -id "$win" | awk '/Map State/{print $NF}'); x2=$(xwininfo -id "$win" | awk '/Absolute upper-left X/{print $NF}')
scrw=$(xdpyinfo | awk '/dimensions/{split($2,a,"x"); print a[1]}')
check "panel hidden after Esc (map state $state, x $x2 of screen $scrw)" '[ "$state" != IsViewable ] || [ "$x2" -ge "$scrw" ]'
r0=$(rows); sleep 30; r1=$(rows)
check "collection continues while hidden ($r0 -> $r1 rows in 30 s)" '[ "$r1" -gt "$r0" ]'
# backend: in-process (default, Rust) or a child process (STARLINK_BACKEND_CMD / python)
BPID=$(pgrep -P $APP -f 'app.run|starlink-core' | head -1)
PORT=$(grep -o 'ready on 127.0.0.1:[0-9]*' "$OUT/app.log" | tail -1 | cut -d: -f2)
up() { (exec 3<>/dev/tcp/127.0.0.1/$PORT) 2>/dev/null; }
check "backend alive while hidden (port $PORT${BPID:+, pid $BPID})" '[ -n "$PORT" ] && up'

# a second launch must not start a second backend: it shows the running instance's panel
src-tauri/target/debug/starlink-monitor >"$OUT/second.log" 2>&1; rc=$?; sleep 1.5
x3=$(xwininfo -id "$win" | awk '/Absolute upper-left X/{print $NF}')
nb_mine=$(grep -c 'ready on 127.0.0.1' "$OUT/app.log")
check "second launch returns at once (rc $rc) and re-shows the panel (x $x3)" '[ "$rc" = 0 ] && [ "$x3" -lt "$scrw" ]'
check "still exactly one backend for this instance ($nb_mine)" '[ "$nb_mine" = 1 ]'
# explicit Exit (same code path as tray -> Exit and the header power button: app.exit)
src-tauri/target/debug/starlink-monitor --quit >>"$OUT/second.log" 2>&1
t0=$(date +%s)
for _ in $(seq 1 120); do kill -0 $APP 2>/dev/null || break; sleep 0.1; done
check "app process exited after Exit ($(( $(date +%s) - t0 )) s)" '! kill -0 $APP 2>/dev/null'
sleep 1
check "backend process exited / port closed" '([ -z "$BPID" ] || ! kill -0 $BPID 2>/dev/null) && ! up'
check "backend logged a clean stop" 'grep -q "Backend stopped" "$OUT/data/logs/backend.log" && grep -q "stopped cleanly" "$OUT/data/logs/backend.log"'
integ=$($PY -c "import sqlite3,sys; print(sqlite3.connect(sys.argv[1]).execute('pragma integrity_check').fetchone()[0])" "$DB")
check "database integrity after exit ($integ)" '[ "$integ" = ok ]'
last=$($PY -c "import sqlite3,sys; print(sqlite3.connect(sys.argv[1]).execute(\"select message from dish_events order by ts desc limit 1\").fetchone()[0])" "$DB")
check "last stored event is the shutdown event ('$last')" '[ "$last" = "Backend stopped" ]'
kill $APP 2>/dev/null
exit $fail
