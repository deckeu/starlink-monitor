#!/bin/bash
# Build Starlink Monitor for iPhone/iPad ON LINUX (ios-dev distrobox), no Mac / Xcode needed:
#   1. Rust staticlib (Tauri shell + Rust backend + embedded UI)    -> build-rust.sh
#   2. SwiftPM app package: Tauri's iOS API + notification plugin (Swift, normally built by
#      Xcode) + a one-line entry point calling Tauri's start_app, linked against the Rust lib
#   3. xtool packs it into an unsigned .ipa (sign + install with Impactor / xtool / Sideloadly)
# Prerequisite (once): `xtool sdk install Xcode_26.x.xip` (iOS SDK from Apple's Xcode download).
#   scripts/ios-linux/build-ipa.sh   -> dist-mobile/starlink-monitor_<version>_ios_linux.ipa
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
. ~/.local/share/swiftly/env.sh
export APPIMAGE_EXTRACT_AND_RUN=1
V=$(python3 -c "import json; print(json.load(open('$ROOT/src-tauri/tauri.conf.json'))['version'])")

# the UI is embedded into the Rust lib: build it first in the starlink-dev box (bun run build)
newest_src=$(find "$ROOT/frontend/src" "$ROOT/frontend/index.html" -type f -printf '%T@\n' | sort -n | tail -1)
dist=$(stat -c %Y "$ROOT/frontend/dist/index.html" 2>/dev/null || echo 0)
if [ "${dist%.*}" -lt "${newest_src%.*}" ]; then
  echo "frontend/dist is older than frontend/src: run 'bun run build' in the starlink-dev box first"; exit 1
fi
"$ROOT/scripts/ios-linux/build-rust.sh"
LIBDIR=$ROOT/src-tauri/target-ios/aarch64-apple-ios/release

REG=$(ls -d ~/.cargo/registry/src/*/ | head -1)
TAURI=$(grep -A1 '^name = "tauri"$' "$ROOT/src-tauri/Cargo.lock" | grep -oP 'version = "\K[^"]+')
W=$ROOT/src-tauri/target-ios/app; rm -rf "$W"; mkdir -p "$W/Sources/StarlinkMonitor" "$W/deps"
# Swift packages as the Tauri CLI would hand them to Xcode: Tauri's iOS API + every plugin in
# Cargo.lock that ships an ios/ Swift package (its init_plugin_<name> is called from Rust)
cp -r "$REG/tauri-$TAURI/mobile/ios-api" "$W/deps/tauri-api"
PKGS='.package(name: "Tauri", path: "deps/tauri-api"),'
PRODS='.product(name: "Tauri", package: "Tauri"),'
for name in $(grep -oP '^name = "\Ktauri-plugin-[a-z0-9-]+' "$ROOT/src-tauri/Cargo.lock" | sort -u); do
  ver=$(grep -A1 "^name = \"$name\"$" "$ROOT/src-tauri/Cargo.lock" | grep -oP 'version = "\K[^"]+' | head -1 || true)
  src="$REG/$name-$ver/ios"
  [ -f "$src/Package.swift" ] || continue
  # only plugins compiled for iOS (desktop-only ones are cfg'd out and must not be linked)
  grep -q "$name" "$ROOT/src-tauri/Cargo.toml" || continue
  cp -r "$src" "$W/deps/$name"
  sed -i 's#path: "../.tauri/tauri-api"#path: "../tauri-api"#' "$W/deps/$name/Package.swift"
  prod=$(grep -oP '\.library\(\s*name:\s*"\K[^"]+' "$W/deps/$name/Package.swift" | head -1 || true)
  [ -n "$prod" ] || prod=$(tr -d '\n' < "$W/deps/$name/Package.swift" | grep -oP '\.library\(\s*name:\s*"\K[^"]+' | head -1 || true)
  pkg=$(grep -oP 'name:\s*"\K[^"]+' "$W/deps/$name/Package.swift" | head -1 || true)
  PKGS="$PKGS .package(name: \"$pkg\", path: \"deps/$name\"),"
  PRODS="$PRODS .product(name: \"$prod\", package: \"$pkg\"),"
  echo "swift plugin: $name $ver (product $prod)"
done
# plain library products: SwiftPM links their objects into the app directly (xtool's librarian
# does not get the "-static" flag SwiftPM's archiving step expects)
sed -i 's/^\( *\)type: \.static,$/\1\/\/ (static product type removed for the Linux build)/' "$W"/deps/*/Package.swift
cp -r "$ROOT/src-tauri/icons/icon.png" "$W/AppIcon.png"

cat > "$W/Sources/StarlinkMonitor/App.swift" <<'E'
// Entry point: hand over to Tauri (Rust), which runs the UIKit app with the webview.
@_silgen_name("start_app")
func start_app()

@main
struct StarlinkMonitorMain {
  static func main() { start_app() }
}
E

cat > "$W/Package.swift" <<E
// swift-tools-version: 6.0
import PackageDescription
let package = Package(
  name: "StarlinkMonitor",
  platforms: [.iOS(.v15)],
  products: [.library(name: "StarlinkMonitor", targets: ["StarlinkMonitor"])],
  dependencies: [$PKGS],
  targets: [
    .target(
      name: "StarlinkMonitor",
      dependencies: [$PRODS],
      linkerSettings: [
        .unsafeFlags(["-L$LIBDIR", "-lstarlink_monitor_lib"]),
        .linkedLibrary("iconv"), .linkedLibrary("objc"), .linkedLibrary("c++"),
        .linkedFramework("WebKit"), .linkedFramework("UIKit"), .linkedFramework("UserNotifications"),
        .linkedFramework("CoreData"), .linkedFramework("CoreLocation"), .linkedFramework("CoreText"),
        .linkedFramework("CoreImage"), .linkedFramework("CloudKit"), .linkedFramework("QuartzCore"),
        .linkedFramework("CoreGraphics"), .linkedFramework("Foundation"), .linkedFramework("CoreFoundation"),
        .linkedFramework("Security"), .linkedFramework("SystemConfiguration"),
      ]
    ),
  ]
)
E

cat > "$W/xtool.yml" <<E
version: 1
bundleID: space.lpenna.starlinkmonitor
product: StarlinkMonitor
infoPath: Info.plist
iconPath: AppIcon.png
E

python3 - "$ROOT/src-tauri/Info.ios.plist" "$W/Info.plist" "$V" <<'E'
import plistlib, sys
extra = plistlib.load(open(sys.argv[1], "rb"))          # local network + ATS + iPad orientations
d = {"CFBundleDisplayName": "Starlink Monitor", "CFBundleName": "Starlink Monitor",
     "CFBundleShortVersionString": sys.argv[3], "CFBundleVersion": sys.argv[3],
     "UILaunchScreen": {}, "UIApplicationSupportsIndirectInputEvents": True,
     "UISupportedInterfaceOrientations": ["UIInterfaceOrientationPortrait", "UIInterfaceOrientationLandscapeLeft",
                                          "UIInterfaceOrientationLandscapeRight"]}
d.update(extra)
plistlib.dump(d, open(sys.argv[2], "wb"))
E

cd "$W"
xtool dev build --configuration release --ipa 2>&1 | tee "$W/xtool-build.log" | grep -vE '^\\[[0-9]+/[0-9]+\\] (Compiling|Write)' | tail -40
IPA=$(find "$W" -name '*.ipa' -newer "$W/xtool.yml" | head -1)
[ -n "$IPA" ] || { echo "no .ipa produced"; exit 1; }
mkdir -p "$ROOT/dist-mobile"
cp "$IPA" "$ROOT/dist-mobile/starlink-monitor_${V}_ios_linux.ipa"
ls -l "$ROOT/dist-mobile/starlink-monitor_${V}_ios_linux.ipa"
