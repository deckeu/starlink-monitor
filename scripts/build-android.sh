#!/usr/bin/env bash
# Android release APK (arm64, phones/tablets) - run inside the starlink-dev distrobox:
#   scripts/build-android.sh      -> dist-mobile/starlink-monitor_<version>_android.apk
# Signs with the local release keystore (~/Android/starlink-monitor-release.jks, password in
# ~/Android/starlink-monitor-keystore.pass - neither is in git). Same Rust backend as desktop.
set -euo pipefail
cd "$(dirname "$0")/.."
source ~/Android/env.sh
export PATH=$HOME/.bun/bin:$HOME/.cargo/bin:$PATH NDK_HOME=$ANDROID_HOME/ndk/$(ls $ANDROID_HOME/ndk | sort -V | tail -1)
KS=~/Android/starlink-monitor-release.jks; PASS=~/Android/starlink-monitor-keystore.pass
[ -f "$KS" ] && [ -f "$PASS" ] || { echo "missing keystore $KS or $PASS"; exit 1; }
BT=$ANDROID_HOME/build-tools/$(ls $ANDROID_HOME/build-tools | sort -V | tail -1)
V=$(python3 -c 'import json; print(json.load(open("src-tauri/tauri.conf.json"))["version"])')
bun tauri android build --apk --target aarch64
U=$(find src-tauri/gen/android/app/build/outputs/apk -name '*release-unsigned.apk' -newer src-tauri/tauri.conf.json | head -1)
[ -n "$U" ] || U=$(ls -t $(find src-tauri/gen/android/app/build/outputs/apk -name '*release*.apk') | head -1)
mkdir -p dist-mobile
OUT=dist-mobile/starlink-monitor_${V}_android.apk
"$BT/zipalign" -f -p 4 "$U" "$OUT.aligned"
"$BT/apksigner" sign --ks "$KS" --ks-pass "file:$PASS" --out "$OUT" "$OUT.aligned"
rm -f "$OUT.aligned"
"$BT/apksigner" verify --print-certs "$OUT" | head -2
ls -lh "$OUT"
