#!/usr/bin/env bash
# Off-screen check that Settings -> Save really persists manual coordinates (regression:
# structuredClone on a Svelte state proxy threw in WebKit and Save silently did nothing).
# Usage: scripts/headless-session.sh scripts/test-settings-headless.sh OUTDIR
# Env: SAVE_X/SAVE_Y = Save button position in the 560 px crop (found from settings.png).
set -uo pipefail
OUT=${1:-$TMPDIR/settings-test}; rm -rf "$OUT"; mkdir -p "$OUT/data"
cd "$(dirname "$0")/.."
export STARLINK_MONITOR_DATA_DIR="$OUT/data" STARLINK_MONITOR_CONFIG="$OUT/config.toml" XDG_CONFIG_HOME="$OUT/xdg" XDG_DATA_HOME="$OUT/xdgdata"
cp ~/.local/share/starlink-monitor/omm_cache.json "$OUT/data/" 2>/dev/null
printf '[location]\nsource = "manual"\nlatitude = 45.0\nlongitude = 10.0\naltitude_m = 100.0\n\n[notifications]\ndesktop = false\n' > "$OUT/config.toml"   # never notify from tests
src-tauri/target/debug/starlink-monitor >"$OUT/app.log" 2>&1 &
APP=$!
for _ in $(seq 1 150); do win=$(xdotool search --name '^Starlink Monitor$' 2>/dev/null | head -1); [ -n "$win" ] && break; sleep 0.1; done
sleep 4
px=$(xwininfo -id "$win" | awk '/Absolute upper-left X/{print $NF}')
shot() { import -window root -crop 560x1000+$((px - 20))+0 "$OUT/$1.png"; }
xdotool mousemove $((px + 450)) 55 click 1; sleep 2; shot settings      # Settings tab
# latitude field: triple-click to select, type a new value
xdotool mousemove $((px - 20 + ${LAT_X:-90})) ${LAT_Y:-190} click --repeat 3 1; sleep 0.2
xdotool type --delay 20 "41.5"; sleep 0.3
xdotool mousemove $((px - 20 + ${SAVE_X:-60})) ${SAVE_Y:-640} click 1; sleep 2; shot saved
grep -A4 '^\[location\]' "$OUT/config.toml"
grep -E 'frontend' "$OUT/data/logs/backend.log" | grep -iE 'error|clone' | head -3
kill -TERM $APP; sleep 2
