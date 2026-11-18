#!/usr/bin/env bash
# Release build for Linux (spec section 12 / M6). Run inside the starlink-dev distrobox:
#   scripts/build-linux.sh            -> .deb, .rpm and .AppImage under src-tauri/target/release/bundle/
# The backend (core/, Rust) is linked into the app itself - nothing else to bundle.
# 1. core tests + standalone smoke test (READY, /health, WebSocket, graceful shutdown)
# 2. Tauri release build with the bundle config
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH=$HOME/.bun/bin:$HOME/.cargo/bin:$PATH
command -v file >/dev/null || { echo "missing 'file' (appimagetool needs it): sudo dnf install -y file"; exit 1; }
(cd core && cargo test --release -q)
scripts/smoke-core.sh
bun install --frozen-lockfile
# linuxdeploy (AppImage) needs FUSE or extract-and-run inside containers
export APPIMAGE_EXTRACT_AND_RUN=1 NO_STRIP=1
bun tauri build --config src-tauri/tauri.bundle.conf.json --bundles deb,rpm,appimage
find src-tauri/target/release/bundle -maxdepth 2 -type f \( -name '*.deb' -o -name '*.rpm' -o -name '*.AppImage' \) -exec ls -lh {} \;
