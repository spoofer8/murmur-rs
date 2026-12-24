#!/usr/bin/env bash
# Builds "dist/Murmur RS <version> setup.exe" on a Mac. Needs cargo-xwin, LLVM and makensis (Homebrew).
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:/opt/homebrew/opt/llvm/bin:$PATH"
[ -f vendor-bin/windows/vcredist/vc_redist.x64.exe ] || scripts/fetch-engines.sh windows
cargo xwin build --release --target x86_64-pc-windows-msvc
mkdir -p dist
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
makensis -V2 "-DVERSION=$version" packaging/windows/installer.nsi
du -h "dist/Murmur RS $version setup.exe"
