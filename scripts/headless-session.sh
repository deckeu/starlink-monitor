#!/usr/bin/env bash
# Run a command inside an invisible, private desktop for GUI tests - nothing appears on the
# real screen, nothing can take focus or input from the user, tray icons never reach the real
# Plasma tray.
#
#   scripts/headless-session.sh <command...>
#
# Session: Xvfb (virtual X server, no physical output) + Openbox (EWMH window manager) + a
# private D-Bus session bus and runtime dir. The real desktop's DISPLAY / WAYLAND_DISPLAY /
# DBUS_SESSION_BUS_ADDRESS are stripped, so the command cannot reach it.
# Run inside the starlink-dev distrobox. Screenshot from inside: import -window root shot.png
#
# Env: HEADLESS_WIDTH/HEIGHT (default 2560x1440), HEADLESS_PANEL (px reserved at the bottom
# like a taskbar, default 46), KEEP_LOG=path (copy Xvfb/WM logs there).
set -euo pipefail

W=${HEADLESS_WIDTH:-2560}
H=${HEADLESS_HEIGHT:-1440}
PANEL=${HEADLESS_PANEL:-46}
RT=$(mktemp -d "${TMPDIR:-/tmp}/sm-headless.XXXXXX")
chmod 700 "$RT"

# a free display number (the X socket dir is shared with the host, so skip used ones)
N=90
while [ -e "/tmp/.X11-unix/X$N" ] || [ -e "/tmp/.X$N-lock" ]; do N=$((N + 1)); done

cleanup() {
  [ -n "${XV:-}" ] && kill "$XV" 2>/dev/null || true
  wait 2>/dev/null || true
  [ -n "${KEEP_LOG:-}" ] && cat "$RT"/*.log > "$KEEP_LOG" 2>/dev/null || true
  rm -rf "$RT"
}
trap cleanup EXIT

Xvfb ":$N" -screen 0 "${W}x${H}x24" -nolisten tcp -noreset >"$RT/xvfb.log" 2>&1 &
XV=$!
for _ in $(seq 1 100); do [ -e "/tmp/.X11-unix/X$N" ] && break; sleep 0.05; done

export DISPLAY=":$N" XDG_RUNTIME_DIR="$RT" XDG_SESSION_TYPE=x11 HEADLESS=1 RT
unset WAYLAND_DISPLAY XAUTHORITY DBUS_SESSION_BUS_ADDRESS SESSION_MANAGER

# a fake taskbar strut so the work area differs from the screen, like on the real desktop
cat > "$RT/rc.xml" <<EOF
<?xml version="1.0"?>
<openbox_config xmlns="http://openbox.org/3.4/rc">
  <margins><top>0</top><bottom>$PANEL</bottom><left>0</left><right>0</right></margins>
</openbox_config>
EOF

dbus-run-session -- bash -c '
  openbox --config-file "$RT/rc.xml" >"$RT/openbox.log" 2>&1 &
  WM=$!
  trap "kill $WM 2>/dev/null" EXIT
  for _ in $(seq 1 100); do xprop -root _NET_WORKAREA 2>/dev/null | grep -q = && break; sleep 0.05; done
  "$@"
' bash "$@"
