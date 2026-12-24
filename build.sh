#!/bin/sh
# Builds fastclip.exe and the installer from Linux. Needs mingw-w64, nsis and the Rust target.
set -e
cd "$(dirname "$0")"
cargo build --release --target x86_64-pc-windows-gnu
mkdir -p dist
cp target/x86_64-pc-windows-gnu/release/fastclip.exe dist/
makensis -V2 assets/installer.nsi
ls -l dist
