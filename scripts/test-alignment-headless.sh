#!/usr/bin/env bash
# Off-screen check of the Alignment tab (history + live calibration) against the real dish.
# Usage: scripts/headless-session.sh scripts/test-alignment-headless.sh OUTDIR
# Screenshots: align-history.png (after ~40 s of sampling), align-calib.png (live, 5 s window).
# Prints webview/backend CPU with the calibration view open (8 ms polling).
set -uo pipefail
OUT=${1:-$TMPDIR/align-test}; rm -rf "$OUT"; mkdir -p "$OUT/data"
cd "$(dirname "$0")/.."
export STARLINK_MONITOR_DATA_DIR="$OUT/data" STARLINK_MONITOR_CONFIG="$OUT/config.toml" XDG_CONFIG_HOME="$OUT/xdg" XDG_DATA_HOME="$OUT/xdgdata"
cp ~/.local/share/starlink-monitor/omm_cache.json "$OUT/data/" 2>/dev/null
grep -A4 '^\[location\]' ~/.config/starlink-monitor/config.toml > "$OUT/config.toml"
printf '\n[notifications]\ndesktop = false\n' >> "$OUT/config.toml"     # never pop notifications from tests
src-tauri/target/debug/starlink-monitor >"$OUT/app.log" 2>&1 &
APP=$!
for _ in $(seq 1 150); do win=$(xdotool search --name '^Starlink Monitor$' 2>/dev/null | head -1); [ -n "$win" ] && break; sleep 0.1; done
sleep 3
px=$(xwininfo -id "$win" | awk '/Absolute upper-left X/{print $NF}')
shot() { import -window root -crop 560x1100+$((px - 20))+0 "$OUT/$1.png"; }
cpu() { local p=$(pgrep -P $APP -f WebKitWebProcess | head -1) q=$(pgrep -P $APP -f 'app.run' | head -1)
  local a=$(awk '{print $14+$15}' /proc/$p/stat) qa=$(awk '{print $14+$15}' /proc/$q/stat); sleep 5
  local b=$(awk '{print $14+$15}' /proc/$p/stat) qb=$(awk '{print $14+$15}' /proc/$q/stat) hz=$(getconf CLK_TCK)
  awk -v a=$a -v b=$b -v qa=$qa -v qb=$qb -v hz=$hz 'BEGIN{printf "webview %.1f%%  backend %.1f%% of one core\n", (b-a)*100/5/hz, (qb-qa)*100/5/hz}'; }
xdotool mousemove $((px + ${TAB_X:-200})) 55 click 1; sleep 40; shot align-history
echo "--- history view: $(cpu)"
xdotool mousemove $((px - 20 + ${CAL_X:-227})) ${CAL_Y:-90} click 1; sleep 6; shot align-calib
echo "--- live calibration: $(cpu)"
xdotool mousemove $((px + 30)) 55 click 1; sleep 3
echo "--- back on Overview: $(cpu)"
grep -iE 'frontend.*(error|warn)|Traceback|notify' "$OUT/data/logs/backend.log" | head -5
B=$OUT/data/*.db
backend/.venv/bin/python -c "import sqlite3,glob; c=sqlite3.connect(glob.glob('$OUT/data/*.db')[0]); print('alignment rows stored:', c.execute('select count(*) from alignment_samples').fetchone()[0])"
kill -TERM $APP; sleep 3
