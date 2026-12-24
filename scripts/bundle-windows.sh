#!/usr/bin/env bash
# Builds "dist/Murmur RS <version> setup.exe", on Windows (in Git Bash, with NSIS) or on a Mac with cargo-xwin,
# LLVM and makensis from Homebrew.
set -euo pipefail
cd "$(dirname "$0")/.."
if [ "${OS:-}" = Windows_NT ]; then
  cargo="cargo"
  export PATH="$PATH:/usr/bin/core_perl:/c/Program Files (x86)/NSIS"
else
  cargo="cargo xwin"
  export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:/opt/homebrew/opt/llvm/bin:$PATH"
fi
[ -f vendor-bin/windows/vcredist/vc_redist.x64.exe ] || scripts/fetch-engines.sh windows
$cargo build --locked --release --target x86_64-pc-windows-msvc
mkdir -p dist
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
makensis -V2 "-DVERSION=$version" packaging/windows/installer.nsi
du -h "dist/Murmur RS $version setup.exe"
