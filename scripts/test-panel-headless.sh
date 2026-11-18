#!/usr/bin/env bash
# Off-screen panel test: launches the Tauri dev build inside scripts/headless-session.sh,
# samples the window position during open/close slides, takes screenshots.
# Usage (inside starlink-dev): scripts/headless-session.sh scripts/test-panel-headless.sh OUTDIR
set -uo pipefail
OUT=${1:-$TMPDIR/panel-test}; mkdir -p "$OUT"
cd "$(dirname "$0")/.."
BIN=src-tauri/target/debug/starlink-monitor
# throwaway config/data: the user's real settings and database are never touched. The location
# below is a TEST fixture only (so the satellite views have an observer), not the dish location.
export STARLINK_MONITOR_DATA_DIR="$OUT/data" STARLINK_MONITOR_CONFIG="$OUT/config.toml"
mkdir -p "$OUT/data"; cp ~/.local/share/starlink-monitor/omm_cache.json "$OUT/data/" 2>/dev/null
printf '[location]\nsource = "manual"\nlatitude = 45.0\nlongitude = 10.0\naltitude_m = 100.0\n\n[notifications]\ndesktop = false\n' > "$OUT/config.toml"   # never notify from tests
export XDG_CONFIG_HOME="$OUT/xdg" XDG_DATA_HOME="$OUT/xdgdata"   # Tauri's own window.json too
SLIDE_DEBUG=1 "$BIN" >"$OUT/app.log" 2>&1 &
APP=$!
win=""
for _ in $(seq 1 150); do win=$(xdotool search --name '^Starlink Monitor$' 2>/dev/null | head -1); [ -n "$win" ] && break; sleep 0.1; done
[ -z "$win" ] && { echo "FAIL: window never appeared"; kill $APP; exit 1; }
sample() { for _ in $(seq 1 16); do xwininfo -id "$win" | awk '/Absolute upper-left X/{x=$NF} /Map State/{m=substr($NF,3,4)} END{printf "%s/%s ", x, m}'; sleep 0.02; done; echo; }
sleep 4                                                     # first slide-in + page load
echo "open:   $(xwininfo -id $win | awk '/upper-left X/{x=$NF}/Width/{w=$NF}/Height/{h=$NF}END{print "x="x" w="w" h="h}')"
import -window root "$OUT/open.png"
# toggle through the tray menu over the PRIVATE session bus
item=$(busctl --user get-property org.kde.StatusNotifierWatcher /StatusNotifierWatcher org.kde.StatusNotifierWatcher RegisteredStatusNotifierItems 2>/dev/null | tr ' ' '\n' | grep -i tray_app | tr -d '"')
echo "tray item on private bus: ${item:-none (no StatusNotifierWatcher in the test session)}"
# menu item id of "Show / hide panel" (ids shift when entries are added above it)
toggle_id() { gdbus call --session --dest "$1" --object-path "$2" --method com.canonical.dbusmenu.GetLayout -- 0 -1 '[]' 2>/dev/null \
                | grep -oP '\((\d+), \{[^}]*Show / hide panel' | grep -oP '^\(\K\d+'; }
toggle() { gdbus call --session --dest "$1" --object-path "$2" --method com.canonical.dbusmenu.Event -- "${TID:=$(toggle_id "$1" "$2")}" clicked '<"">' 0 >/dev/null 2>&1; }
if [ -z "$item" ]; then   # find the dbusmenu object directly
  for s in $(busctl --user list --no-legend | awk '{print $1}' | grep '^:'); do
    p=$(busctl --user tree "$s" 2>/dev/null | grep -oE '/org/ayatana/NotificationItem/[^ ]*/Menu' | head -1)
    [ -n "$p" ] && { svc=$s; mp=$p; break; }
  done
else svc=${item%%/*}; mp=/${item#*/}/Menu; fi
echo "menu: ${svc:-?} ${mp:-?} (toggle item $(toggle_id "$svc" "$mp"))"
echo -n "close:  "; toggle "$svc" "$mp"; sample; sleep 0.5
echo -n "reopen: "; toggle "$svc" "$mp"; sample; sleep 0.6
import -window root "$OUT/reopen.png"
# click through every page (panel-relative nav x positions), screenshot each
px=$(xwininfo -id "$win" | awk '/Absolute upper-left X/{print $NF}')
i=0
for name in Overview Satellites Alignment Network History Settings; do      # 6 tabs, ~82 px apart
  xdotool mousemove $((px + 83 + i * 82)) 55 click 1; sleep 2.5
  import -window root -crop 560x1440+$((px - 20))+0 "$OUT/page-$name.png"; i=$((i + 1))
done
xdotool mousemove $((px + 165)) 55 click 1; sleep 1.5                # Satellites: pick a satellite row
xdotool mousemove $((px + 120)) 700 click 1; sleep 3
import -window root -crop 560x1440+$((px - 20))+0 "$OUT/page-Satellites-selected.png"
grep '^\[slide\]' "$OUT/app.log" | awk 'NR%8==1' | head -20 > "$OUT/slide.txt"
kill -TERM $APP; for _ in $(seq 1 100); do kill -0 $APP 2>/dev/null || break; sleep 0.1; done
grep -E 'stopped cleanly|did not stop' "$OUT/app.log" | tail -1
