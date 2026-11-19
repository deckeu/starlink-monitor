#!/bin/bash
# One-time: Windows cross-build toolchain in the starlink-dev box (NSIS installer + MSVC target via cargo-xwin)
set -e
export PATH=$HOME/.cargo/bin:$PATH
sudo dnf install -y -q mingw64-nsis llvm lld clang wget unzip >/dev/null
# x86 stubs + plugins MUST match the makensis version (Fedora ships only amd64 ones). A 3.08 stub
# with makensis 3.12 builds an installer that shows its pages, exits 0 and installs nothing.
NV=$(makensis -VERSION | tr -d v)
if ! [ -f /usr/share/nsis/.x86-stubs-$NV ]; then
  cd /tmp && rm -rf nsis-$NV* && wget -q -O nsis-$NV.zip "https://sourceforge.net/projects/nsis/files/NSIS%203/$NV/nsis-$NV.zip/download" && unzip -q nsis-$NV.zip
  sudo mkdir -p /usr/share/nsis/Plugins/x86-unicode /usr/share/nsis/Plugins/x86-ansi
  sudo cp nsis-$NV/Stubs/*-x86-* /usr/share/nsis/Stubs/
  sudo cp nsis-$NV/Plugins/x86-unicode/*.dll /usr/share/nsis/Plugins/x86-unicode/
  sudo cp nsis-$NV/Plugins/x86-ansi/*.dll /usr/share/nsis/Plugins/x86-ansi/
  sudo touch /usr/share/nsis/.x86-stubs-$NV
fi
rustup target add x86_64-pc-windows-msvc
command -v cargo-xwin >/dev/null || cargo install --locked cargo-xwin
which makensis clang lld-link cargo-xwin
echo WIN-CROSS-READY
