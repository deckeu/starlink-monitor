#!/usr/bin/env bash
# Off-screen check of the Cesium globe (Satellites -> Globe). Usage:
#   scripts/headless-session.sh scripts/test-globe-headless.sh OUTDIR
# Screenshots: sat.png (sky view), globe1.png (globe), globe-all.png (whole constellation),
# globe-sel.png (after clicking the table's first row = selected + track). Prints CPU per state.
set -uo pipefail
OUT=${1:-$TMPDIR/globe-test}; mkdir -p "$OUT/data"
cd "$(dirname "$0")/.."
export STARLINK_MONITOR_DATA_DIR="$OUT/data" STARLINK_MONITOR_CONFIG="$OUT/config.toml" XDG_CONFIG_HOME="$OUT/xdg" XDG_DATA_HOME="$OUT/xdgdata"
cp ~/.local/share/starlink-monitor/omm_cache.json "$OUT/data/" 2>/dev/null
ln -sfn ~/.local/share/starlink-monitor/map_cache "$OUT/data/map_cache"
grep -A4 '^\[location\]' ~/.config/starlink-monitor/config.toml > "$OUT/config.toml"
printf '\n[notifications]\ndesktop = false\n' >> "$OUT/config.toml"     # never notify (or play sounds) from tests
src-tauri/target/debug/starlink-monitor >"$OUT/app.log" 2>&1 &
APP=$!
for _ in $(seq 1 150); do win=$(xdotool search --name '^Starlink Monitor$' 2>/dev/null | head -1); [ -n "$win" ] && break; sleep 0.1; done
sleep 4
px=$(xwininfo -id "$win" | awk '/Absolute upper-left X/{print $NF}')
shot() { import -window root -crop 560x760+$((px - 20))+0 "$OUT/$1.png"; }
cpu() { local p=$(pgrep -P $APP -f WebKitWebProcess | head -1) q=$(pgrep -P $APP -f 'app.run' | head -1)
  local a=$(awk '{print $14+$15}' /proc/$p/stat) qa=$(awk '{print $14+$15}' /proc/$q/stat); sleep 5
  local b=$(awk '{print $14+$15}' /proc/$p/stat) qb=$(awk '{print $14+$15}' /proc/$q/stat) hz=$(getconf CLK_TCK)
  awk -v a=$a -v b=$b -v qa=$qa -v qb=$qb -v hz=$hz 'BEGIN{printf "webview %.1f%%  backend %.1f%% of one core\n", (b-a)*100/5/hz, (qb-qa)*100/5/hz}'; }
xdotool mousemove $((px + 143)) 55 click 1; sleep 3; shot sat   # Satellites tab
GX=${GLOBE_X:-62}; GY=${GLOBE_Y:-141}
xdotool mousemove $((px - 20 + GX)) $GY click 1; sleep 15; shot globe1
echo "--- globe: $(cpu)"
CX=${ALL_X:-60}; CY=${ALL_Y:-170}
xdotool mousemove $((px - 20 + CX)) $CY click 1; sleep 8; shot globe-all
echo "--- globe + constellation: $(cpu)"
xdotool mousemove $((px - 20 + CX)) $CY click 1; sleep 1
# click a blue satellite dot found in the globe screenshot (needs the backend venv's Pillow)
shot pre-sel
read DX DY < <(backend/.venv/bin/python - "$OUT/pre-sel.png" <<'PY'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGB"); w, h = im.size
best = None
for y in range(200, 640, 2):
    for x in range(40, w - 40, 2):
        r, g, b = im.getpixel((x, y))
        if abs(r - 0x6c) < 12 and abs(g - 0xb6) < 12 and abs(b - 0xff) < 12:
            # prefer a dot with nothing else blue around it (an isolated target)
            n = sum(1 for dx in range(-14, 15, 2) for dy in range(-14, 15, 2)
                    if abs(im.getpixel((min(w - 1, max(0, x + dx)), y + dy))[2] - 0xff) < 12)
            d = -n
            if best is None or d > best[0]:
                best = (d, x, y)
print(best[1], best[2]) if best else print(0, 0)
PY
)
echo "clicking satellite dot at crop ($DX,$DY)"
xdotool mousemove $((px - 20 + DX)) $DY click 1; sleep 5; shot globe-sel
echo "--- globe + selection: $(cpu)"
grep -iE 'error|cesium|webgl' "$OUT/app.log" | grep -v 'pci id' | head -5
kill -TERM $APP; sleep 3
