#!/usr/bin/env bash
# Off-screen check of TradingView-style axis dragging (Alignment history charts + live calibration).
#   scripts/headless-session.sh scripts/test-axisdrag-headless.sh OUTDIR
# Screenshots: ad-0 (auto), ad-y (value axis dragged up = zoom in), ad-x (time axis dragged right =
# zoom in), ad-reset (double-click both axes = auto again), ad-pan / ad-pan-reset (drag inside
# the plot), ad-calib0 / ad-calib-y / ad-calib-x / ad-calib-pan.
# Coordinates are crop-relative (crop starts 20 px left of the panel); override with env vars.
set -uo pipefail
OUT=${1:-$TMPDIR/axisdrag-test}; mkdir -p "$OUT/data"
cd "$(dirname "$0")/.."
export STARLINK_MONITOR_DATA_DIR="$OUT/data" STARLINK_MONITOR_CONFIG="$OUT/config.toml" XDG_CONFIG_HOME="$OUT/xdg" XDG_DATA_HOME="$OUT/xdgdata"
cp ~/.local/share/starlink-monitor/omm_cache.json "$OUT/data/" 2>/dev/null
grep -A4 '^\[location\]' ~/.config/starlink-monitor/config.toml > "$OUT/config.toml"
printf '\n[notifications]\ndesktop = false\n' >> "$OUT/config.toml"     # never notify from tests
src-tauri/target/debug/starlink-monitor >"$OUT/app.log" 2>&1 &
APP=$!
for _ in $(seq 1 150); do win=$(xdotool search --name '^Starlink Monitor$' 2>/dev/null | head -1); [ -n "$win" ] && break; sleep 0.1; done
sleep 3
px=$(xwininfo -id "$win" | awk '/Absolute upper-left X/{print $NF}')
shot() { import -window root -crop 560x1100+$((px - 20))+0 "$OUT/$1.png"; }
X() { echo $((px - 20 + $1)); }
# drag from (x1,y1) to (x2,y2) in crop coordinates, in small steps so pointermove fires
drag() { local x1=$1 y1=$2 x2=$3 y2=$4 n=15
  xdotool mousemove "$(X $x1)" "$y1" mousedown 1; sleep 0.05
  for i in $(seq 1 $n); do xdotool mousemove "$(X $((x1 + (x2 - x1) * i / n)))" $((y1 + (y2 - y1) * i / n)); sleep 0.03; done
  xdotool mouseup 1; sleep 0.8; }
dbl() { xdotool mousemove "$(X $1)" "$2" click --repeat 2 --delay 80 1; sleep 0.8; }

xdotool mousemove $((px + ${TAB_X:-200})) 55 click 1; sleep 20; shot ad-0
YX=${YAX_X:-64}; Y1=${YAX_Y:-300}                     # HORIZONTAL AIM value labels
TX=${TAX_X:-300}; TY=${TAX_Y:-365}                    # HORIZONTAL AIM time labels
drag $YX $Y1 $YX $((Y1 - 90)); shot ad-y
drag $TX $TY $((TX + 120)) $TY; shot ad-x
dbl $YX $Y1; dbl $TX $TY; shot ad-reset
PX=${PLOT_X:-300}; PY=${PLOT_Y:-290}                  # inside the HORIZONTAL AIM plot
drag $PX $PY $((PX + 100)) $((PY + 40)); shot ad-pan      # right = back in time, down = higher values
dbl $PX $PY; shot ad-pan-reset

xdotool mousemove "$(X ${CAL_X:-227})" ${CAL_Y:-90} click 1; sleep 6; shot ad-calib0
CY=${CALY_Y:-300}; CX=${CALY_X:-60}                   # live calibration: first graph value labels
drag $CX $CY $CX $((CY + 80)); sleep 0.5; shot ad-calib-y            # down = zoom out
CTX=${CALT_X:-300}; CTY=${CALT_Y:-382}                # first graph time labels
drag $CTX $CTY $((CTX - 120)) $CTY; sleep 0.5; shot ad-calib-x       # left = zoom out (longer window)
drag 300 300 400 330; sleep 0.5; shot ad-calib-pan                    # pan back in time + values
grep -iE 'frontend.*(error|warn)|Traceback' "$OUT/data/logs/backend.log" | head -5
kill -TERM $APP; sleep 3
