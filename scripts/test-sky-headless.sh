#!/usr/bin/env bash
# Off-screen check of the smooth sky view: opens the Satellites tab, samples the webview's CPU
# and the on-screen fps readout. Usage: scripts/headless-session.sh scripts/test-sky-headless.sh OUTDIR
set -uo pipefail
OUT=${1:-$TMPDIR/sky-test}; mkdir -p "$OUT/data"
cd "$(dirname "$0")/.."
export STARLINK_MONITOR_DATA_DIR="$OUT/data" STARLINK_MONITOR_CONFIG="$OUT/config.toml" XDG_CONFIG_HOME="$OUT/xdg" XDG_DATA_HOME="$OUT/xdgdata"
cp ~/.local/share/starlink-monitor/omm_cache.json "$OUT/data/" 2>/dev/null
# reuse the real tile cache (never re-download tiles for tests) and the user's configured location
ln -sfn ~/.local/share/starlink-monitor/map_cache "$OUT/data/map_cache"
grep -A4 '^\[location\]' ~/.config/starlink-monitor/config.toml > "$OUT/config.toml"
src-tauri/target/debug/starlink-monitor >"$OUT/app.log" 2>&1 &
APP=$!
for _ in $(seq 1 150); do win=$(xdotool search --name '^Starlink Monitor$' 2>/dev/null | head -1); [ -n "$win" ] && break; sleep 0.1; done
sleep 4
px=$(xwininfo -id "$win" | awk '/Absolute upper-left X/{print $NF}')
cpu() { ps -o pid=,comm=,%cpu= --ppid $APP --pid $APP 2>/dev/null; pgrep -f WebKitWebProcess | xargs -r ps -o pid=,comm=,%cpu= -p; }
pidstat_win() { local p=$(pgrep -P $APP -f WebKitWebProcess | head -1) q=$(pgrep -P $APP -f 'app.run' | head -1); local a=$(awk '{print $14+$15}' /proc/$p/stat) qa=$(awk '{print $14+$15}' /proc/$q/stat); sleep 5; local b=$(awk '{print $14+$15}' /proc/$p/stat) qb=$(awk '{print $14+$15}' /proc/$q/stat); echo "backend CPU: $(awk -v a=$qa -v b=$qb -v hz=$(getconf CLK_TCK) 'BEGIN{printf "%.1f", (b-a)*100/5/hz}')% of one core"; local bp=$(pgrep -f '[a]pp.run' | head -1); echo "webview CPU: $(awk -v a=$a -v b=$b -v hz=$(getconf CLK_TCK) 'BEGIN{printf "%.1f", (b-a)*100/5/hz}')% of one core"; }
echo "--- Overview tab:"; pidstat_win
xdotool mousemove $((px + 165)) 55 click 1; sleep 3                  # Satellites tab
echo "--- Satellites tab:"; pidstat_win
import -window root -crop 560x700+$((px - 20))+0 "$OUT/sky1.png"; sleep 0.5
# map selector (row ~141 px from the top; x offsets of None/Satellite/Street/Dark in the crop)
xdotool mousemove $((px - 20 + 66)) 141 click 1; sleep 1                # Sky view (not the globe)
for m in Street:317 Dark:364 None:202 Satellite:258; do
  xdotool mousemove $((px - 20 + ${m#*:})) 141 click 1; sleep 2
  import -window root -crop 560x700+$((px - 20))+0 "$OUT/map-${m%%:*}.png"
done
import -window root -crop 560x700+$((px - 20))+0 "$OUT/sky2.png"
grep -cE '"op": ?"subscribe"' "$OUT/app.log" >/dev/null; grep -E 'sky' "$OUT/app.log" | head -3
# zoom: wheel up 8 notches over a point NE of the chart centre, then drag-pan, then reset
cx=$((px + 240)); cy=$((150 + 230))
xdotool mousemove $((cx + 60)) $((cy - 50)); for _ in $(seq 1 8); do xdotool click 4; sleep 0.05; done; sleep 0.2
import -window root -crop 560x700+$((px - 20))+0 "$OUT/zoom-scaled.png"; sleep 3
import -window root -crop 560x700+$((px - 20))+0 "$OUT/zoom-sharp.png"
xdotool mousedown 1 mousemove_relative --sync -- -80 40 mousemove_relative --sync -- -80 40 mouseup 1; sleep 3
import -window root -crop 560x700+$((px - 20))+0 "$OUT/zoom-panned.png"
for _ in $(seq 1 30); do xdotool click 5; sleep 0.02; done; sleep 1      # zoom out past the limit
import -window root -crop 560x700+$((px - 20))+0 "$OUT/zoom-out-limit.png"
xdotool mousemove $((px + 83)) 55 click 1; sleep 2.5                   # Overview tab
echo "--- back on Overview:"; pidstat_win
kill -TERM $APP; sleep 3
