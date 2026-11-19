# iOS build on Linux (no Mac, no Xcode)

Builds the iPhone/iPad app (`.ipa`, unsigned) on Bazzite with [xtool](https://xtool.sh).

One-time setup:
1. `ios-dev` distrobox (Ubuntu 24.04) with Swift 6.3 (swiftly) and `~/.local/bin/xtool`.
2. Download Xcode 26.x (`.xip`) from developer.apple.com (Apple ID), then
   `xtool sdk install ~/Scaricati/Xcode_26.x_Universal.xip` (no login needed).
3. `rustup target add aarch64-apple-ios`.

Build:
1. `bun run build` (starlink-dev box: the UI is embedded into the Rust library)
2. `distrobox enter ios-dev -- scripts/ios-linux/build-ipa.sh`
   -> `dist-mobile/starlink-monitor_<version>_ios_linux.ipa`

How it works: `build-rust.sh` cross-compiles the Tauri app + Rust backend as a staticlib for
`aarch64-apple-ios` (clang from the Swift toolchain, iOS SDK from the xip). `build-ipa.sh`
generates a SwiftPM package that compiles the Swift code Xcode would normally build (Tauri's iOS
API + every plugin with an `ios/` package), adds a `@main` that calls Tauri's `start_app`, links
the Rust lib and lets `xtool dev build --ipa` assemble the app. Sign + install with Impactor.
