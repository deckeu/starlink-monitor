# Starlink Monitor

Local-first desktop monitor for a Starlink dish: dish telemetry (official local Device API),
independently calculated satellite positions (CelesTrak OMM + Skyfield), network probes,
weather context and history. Every value is tagged **observed / calculated / predicted /
unavailable** with its source. Built to `Starlink_Monitor_Project_Specification_v1.docx`.

| Layer | Tech | Where |
|---|---|---|
| Desktop shell | Tauri 2 (Rust): window, tray, backend supervision | `src-tauri/` |
| Frontend | Svelte 5 + TypeScript, ECharts | `frontend/` |
| Backend | Python 3.12, FastAPI, gRPC, Skyfield/SGP4, SQLAlchemy + SQLite | `backend/` |

## Status (milestones, spec §13)

- **M1 desktop foundation** – done: Tauri window, Svelte UI, supervised backend with
  random-port + per-launch-token handshake, settings (TOML + Settings screen), SQLite (WAL).
- **M2 dish diagnostics** – done: bindings generated from SpaceX `device.proto`
  (`proto/UPSTREAM.txt` records the commit), `get_diagnostics` adapter + optional unofficial
  `get_status` adapter, events on alert/state changes.
- **M3 satellite engine** – done: OMM download/validate/cache (last-known-good kept,
  CelesTrak rate limit respected), vectorized SGP4 for all ~11k satellites (verified against
  Skyfield to < 1e-6°), visibility, passes.
- **M4 Cesium globe** – done: Satellites → Globe (`frontend/src/lib/cesium/`). Earth with the
  same keyless imagery as the sky map (served through the backend tile cache, no Cesium ion),
  dish marker, visibility footprint for the minimum elevation, live visible satellites
  (point primitives updated in place every frame, 30 fps), optional whole constellation,
  selected satellite's predicted track + line of sight, dish boresight arrow only when the dish
  reports it, and a time scrubber over the stored position samples. The 2-D sky plot remains
  (Sky ⇄ Globe).
- **M5 continuous monitoring** – done: collectors keep running while the panel is hidden;
  tray Exit / ⏻ / `starlink-monitor --quit` stop the backend gracefully (API shutdown request,
  SIGTERM fallback, DB writes flushed). Single instance (a second launch shows the panel).
  Settings → *Start at login* (XDG autostart / Windows Run key, starts hidden in the tray).
  Retention: detailed samples for `retention_days`, then hourly avg/min/max rollups
  (`metric_rollups`) for `rollup_retention_days`. Optional scheduled throughput test.
  Verified by `scripts/test-lifecycle-headless.sh`.
- **Since 0.1.1 (unreleased)**: firmware-update notifications (pending + reboot time,
  reminder before the reboot, updated / restarted / failed; Linux desktop, Windows toast,
  optional ntfy phone push; Settings → Notifications) and an **Alignment** tab: horizontal /
  vertical aim vs desired + mount tilt history (0.5 s samples, thinned with age) and a live
  calibration view (8 ms pipelined polling, golden optimal band), ported from StarlinkUpdateWatch.
- **M6 packaging** – Linux done: `scripts/build-linux.sh` → PyInstaller onedir backend
  (bundled as a resource) + .deb / .rpm / .AppImage, validated in a clean Fedora container.
  Windows: `scripts/build-windows.ps1` (build on Windows) or the manual GitHub Actions
  workflow `.github/workflows/release.yml`; not yet built/tested on Windows 11.

## Panel window

Frameless, docked to the right edge of the primary monitor at full work-area height,
horizontally resizable from its left edge, slides in/out (tray click, Esc to hide). On
Linux/Wayland it runs through XWayland (`GDK_BACKEND=x11`, set automatically) because Wayland
clients cannot position windows. Closing/hiding keeps collectors running; **Exit** (tray menu or
⏻) stops the backend cleanly.

## Location

No coordinates are assumed. Settings → Observer location:
- **Dish GPS** (default): enable *Starlink app → Settings → Advanced → Debug data → allow
  location access on the local network*. Until then location-dependent data is "unavailable".
- **Manual**: latitude/longitude/altitude, validated.

## Development (Bazzite)

Tooling lives in the `starlink-dev` Distrobox (Fedora); nothing is layered on the host.

```bash
distrobox enter starlink-dev
export PATH=$HOME/.bun/bin:$HOME/.cargo/bin:$PATH
bun install
bun run tauri dev                     # app + Vite dev server (opens the panel on your desktop)

# backend alone (fixed port 8765, token "dev")
cd backend && .venv/bin/python -m app.run --dev
.venv/bin/python -m pytest -q          # backend tests
scripts/generate-protobuf.sh           # regenerate gRPC bindings
bun run check                          # svelte-check / TypeScript
```

The backend environment `backend/.venv` is a self-contained conda-forge Python 3.12
(micromamba), so the same interpreter runs on the host and inside the box. Recreate with:
`micromamba create -p backend/.venv -c conda-forge python=3.12 && backend/.venv/bin/python -m pip install -r backend/requirements.txt`

### Release builds

```bash
scripts/build-linux.sh                 # inside starlink-dev: backend sidecar + deb/rpm/AppImage
```
Windows 11: `powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1` on a Windows
machine (Rust MSVC, Bun, Python 3.12).

### GUI tests without touching the real desktop

```bash
bun tauri build --debug --no-bundle    # debug binary with the frontend embedded
scripts/headless-session.sh scripts/test-panel-headless.sh /tmp/panel-test
```
Also `test-sky-headless.sh` (sky view, map, zoom), `test-globe-headless.sh` (Cesium globe) and
`test-lifecycle-headless.sh` (M5: collection while hidden, single instance, clean exit).
`headless-session.sh` runs the command on an invisible Xvfb display with its own window
manager and private D-Bus session — no windows, focus changes or tray icons on the real
desktop. The panel test uses a throwaway config/database and a test-only location.

## Runtime data

| | Linux | Windows |
|---|---|---|
| Config | `~/.config/starlink-monitor/config.toml` | `%APPDATA%\starlink-monitor\` |
| Database, orbital cache, logs | `~/.local/share/starlink-monitor/` | `%LOCALAPPDATA%\starlink-monitor\` |

## Known limitations (spec §16)

The serving satellite is not available from the local API; visibility is geometric only.
Dish fields vary by firmware — only fields present in responses are shown. Orbital accuracy
degrades with element age. Weather associations are not proof of cause. Monitoring runs only
while the app process runs (v1).
