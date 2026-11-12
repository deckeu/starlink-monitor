#!/usr/bin/env bash
# M6 validation of the Linux packages in a CLEAN container (no dev toolchain), off-screen.
# Run inside a fresh distrobox that only has the GUI-test harness (Xvfb, openbox, xdotool, ImageMagick):
#   distrobox enter starlink-clean -- scripts/test-package-clean.sh [rpm|appimage] OUTDIR
# Checks: package installs with its declared dependencies, the window opens, the bundled
# PyInstaller backend (not the repo virtualenv) starts and answers, --quit stops it cleanly.
set -uo pipefail
KIND=${1:-rpm}; OUT=${2:-$TMPDIR/pkg-test}; rm -rf "$OUT"; mkdir -p "$OUT/data"
# seed the orbital cache: CelesTrak blocks repeated downloads (never re-download for tests)
cp ~/.local/share/starlink-monitor/omm_cache.json "$OUT/data/" 2>/dev/null
printf '[notifications]\ndesktop = false\n' > "$OUT/config.toml"     # never notify from tests
cd "$(dirname "$0")/.."
BUNDLE=src-tauri/target/release/bundle
fail=0; check() { if eval "$2"; then echo "PASS  [$KIND] $1"; else echo "FAIL  [$KIND] $1"; fail=1; fi; }

case $KIND in
  rpm)
    RPM=$(ls $BUNDLE/rpm/*.rpm | head -1)
    sudo dnf install -y -q "$RPM" >"$OUT/install.log" 2>&1
    check "rpm installs with its dependencies ($(basename "$RPM"))" 'rpm -q starlink-monitor >/dev/null'
    BIN=$(rpm -ql starlink-monitor | grep -E '/bin/' | head -1) ;;
  appimage)
    AI=$(ls $BUNDLE/appimage/*.AppImage | head -1)
    cp "$AI" "$OUT/app.AppImage"; chmod +x "$OUT/app.AppImage"
    export APPIMAGE_EXTRACT_AND_RUN=1
    BIN="$OUT/app.AppImage" ;;
esac
echo "binary: $BIN"

cat > "$OUT/run.sh" <<E
#!/usr/bin/env bash
export STARLINK_MONITOR_DATA_DIR="$OUT/data" STARLINK_MONITOR_CONFIG="$OUT/config.toml" XDG_CONFIG_HOME="$OUT/xdg" XDG_DATA_HOME="$OUT/xdgdata"
export APPIMAGE_EXTRACT_AND_RUN=\${APPIMAGE_EXTRACT_AND_RUN:-}
"$BIN" >"$OUT/app.log" 2>&1 &
APP=\$!
for _ in \$(seq 1 300); do win=\$(xdotool search --name '^Starlink Monitor\$' 2>/dev/null | head -1); [ -n "\$win" ] && break; sleep 0.1; done
echo "window=\$win"
for _ in \$(seq 1 300); do grep -q 'backend\] ready' "$OUT/app.log" && break; sleep 0.1; done
sleep 6
import -window root -crop 640x900+1900+0 "$OUT/window.png"
BP=\$(grep -o 'ready on [0-9.:]* (pid [0-9]*' "$OUT/app.log" | grep -o '[0-9]*\$' | head -1)
tr '\\0' ' ' < /proc/\$BP/cmdline > "$OUT/backend-proc.txt" 2>/dev/null   # the backend THIS app started
"$BIN" --quit >/dev/null 2>&1
for _ in \$(seq 1 120); do kill -0 \$APP 2>/dev/null || break; sleep 0.1; done
kill -0 \$APP 2>/dev/null && echo "still-running" || echo "exited"
E
chmod +x "$OUT/run.sh"
res=$(scripts/headless-session.sh "$OUT/run.sh" 2>/dev/null)
echo "$res" | sed 's/^/  /'
check "window opened" 'echo "$res" | grep -q "window=[0-9]"'
check "backend ready ($(grep -o 'ready on [0-9.:]*' "$OUT/app.log" | head -1))" 'grep -q "backend\] ready" "$OUT/app.log"'
check "backend is the bundled PyInstaller sidecar: $(grep -o '/[^ ]*binaries/starlink-backend/starlink-backend' "$OUT/backend-proc.txt" | head -1)" 'grep -q "binaries/starlink-backend/starlink-backend" "$OUT/backend-proc.txt" && ! grep -q "app.run" "$OUT/backend-proc.txt"'
check "orbital data / collectors ran (database created)" 'ls "$OUT/data/"*.db >/dev/null 2>&1'
check "--quit exits the app" 'echo "$res" | grep -q "^exited"'
check "backend stopped cleanly" 'grep -q "stopped cleanly" "$OUT/data/logs/backend.log"'
[ "$KIND" = rpm ] && sudo dnf remove -y -q starlink-monitor >/dev/null 2>&1
exit $fail
