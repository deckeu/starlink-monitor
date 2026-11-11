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
- **M4 Cesium globe** – next (the Satellites screen has a 2-D sky plot meanwhile).
- **M5 continuous monitoring** – partly: collectors, WebSocket, history, minimal tray
  (show/hide, Exit). Not yet: autostart at login, full tray UX.
- **M6 packaging** – not started (PyInstaller sidecar + AppImage / Windows installer).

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

### GUI tests without touching the real desktop

```bash
bun tauri build --debug --no-bundle    # debug binary with the frontend embedded
scripts/headless-session.sh scripts/test-panel-headless.sh /tmp/panel-test
```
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
