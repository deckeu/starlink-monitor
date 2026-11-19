#!/bin/bash
# Build the iOS app on Linux (ios-dev distrobox): Rust staticlib (Tauri + Rust backend) for
# aarch64-apple-ios with the Darwin SDK that `xtool sdk install Xcode.xip` set up.
set -euo pipefail
. ~/.local/share/swiftly/env.sh
export PATH=$HOME/.cargo/bin:$PATH
TC=$(dirname "$(readlink -f "$(command -v swift)")")         # swift toolchain usr/bin (clang, llvm-ar)
B=~/.config/swiftpm/swift-sdks/darwin.artifactbundle
SDK=$(ls -d $B/Developer/Platforms/iPhoneOS.platform/Developer/SDKs/iPhoneOS[0-9]*.sdk | tail -1)
export IPHONEOS_DEPLOYMENT_TARGET=15.0
export SDKROOT=$SDK
export CC_aarch64_apple_ios="$TC/clang" CXX_aarch64_apple_ios="$TC/clang++" AR_aarch64_apple_ios="$TC/llvm-ar"
export CFLAGS_aarch64_apple_ios="--target=arm64-apple-ios$IPHONEOS_DEPLOYMENT_TARGET -isysroot $SDK"
export CXXFLAGS_aarch64_apple_ios="$CFLAGS_aarch64_apple_ios"
export CC=$TC/clang CXX=$TC/clang++                                # host build scripts
export CARGO_TARGET_DIR=$HOME/starlink-monitor/src-tauri/target-ios
cd ~/starlink-monitor/src-tauri
cargo rustc --lib --release --features tauri/custom-protocol --target aarch64-apple-ios --crate-type staticlib \
  -- --print native-static-libs 2>&1 | tee $TMPDIR/ios-rust.log | grep -E '^(error|warning: unused)|native-static-libs|Finished' | head -20
ls -l $CARGO_TARGET_DIR/aarch64-apple-ios/release/libstarlink_monitor_lib.a
