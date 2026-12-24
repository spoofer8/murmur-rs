#!/usr/bin/env bash
# Downloads the prebuilt speech (transcribe.cpp) and language (llama.cpp) engines into vendor-bin/<os>
# (git-ignored). Usage: scripts/fetch-engines.sh mac|windows. Versions and checksums are pinned.
set -euo pipefail
cd "$(dirname "$0")/.."
TC=https://github.com/handy-computer/transcribe.cpp/releases/download/v0.6.0
LL=https://github.com/ggml-org/llama.cpp/releases/download/b12444
OS=${1:?usage: fetch-engines.sh mac|windows}
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
get() { curl -fsSL --retry 3 -o "$tmp/$2" "$1" && echo "$3  $tmp/$2" | shasum -a 256 -c - >/dev/null || { echo "Download or checksum failed: $1" >&2; exit 1; }; }
out=vendor-bin/$OS; rm -rf "$out"; mkdir -p "$out/transcribe" "$out/llama"
case $OS in
mac)
  get $TC/transcribe-native-0.6.0-macos-arm64-metal.tar.gz tc.tgz fd0449374270bf29e38669dbb503d9ab646b0ee6f04a6fff208f2e76c41bde2a
  get $LL/llama-b12444-bin-macos-arm64.tar.gz ll.tgz e1c00b152caa8c76680a0fbf3029b28b679f904b8fc2d8be9401f74cf41c46e1
  tar xzf "$tmp/tc.tgz" -C "$tmp"; tar xzf "$tmp/ll.tgz" -C "$tmp"
  cp "$tmp"/transcribe-native-*/*.dylib "$out/transcribe/"
  # -L copies the real file under the short name the server links to.
  for l in ggml-base.1 ggml-blas.1 ggml-cpu.1 ggml-metal.1 ggml-rpc.1 ggml.1 llama-common.1 llama.1 mtmd.1 llama-server-impl; do
    cp -L "$tmp/llama-b12444/lib$l.dylib" "$out/llama/"; done
  cp "$tmp/llama-b12444/llama-server" "$out/llama/" ;;
windows)
  get $TC/transcribe-native-0.6.0-windows-x86_64-cpu-vulkan.tar.gz tc.tgz d30604227513b5b6545544940806379b5d4e2349efd47265d4db6611cdab453f
  get $LL/llama-b12444-bin-win-vulkan-x64.zip ll.zip 86a9153509c26b999c61791b48058c9c69bbcf43f2ff66e9b10c64991c472f47
  tar xzf "$tmp/tc.tgz" -C "$tmp"; mkdir "$tmp/ll"
  # Git Bash has no unzip and its tar can't read zips, but the tar that comes with Windows and macOS can.
  untar=/usr/bin/tar; [ "${OS:-}" != Windows_NT ] || untar=/c/Windows/System32/tar.exe
  (cd "$tmp/ll" && "$untar" -xf ../ll.zip)
  cp "$tmp"/transcribe-native-*/*.dll "$out/transcribe/"
  (cd "$tmp/ll" && cp llama-server.exe llama-server-impl.dll llama.dll llama-common.dll mtmd.dll ggml.dll ggml-base.dll \
    ggml-vulkan.dll ggml-cpu-*.dll libomp.dll "$OLDPWD/$out/llama/")
  # Microsoft keeps only the newest at this address, so there is no checksum to pin.
  mkdir "$out/vcredist"; curl -fsSL --retry 3 -o "$out/vcredist/vc_redist.x64.exe" https://aka.ms/vs/17/release/vc_redist.x64.exe ;;
*) echo "unknown system: $OS" >&2; exit 1 ;;
esac
cp -R "$tmp"/transcribe-native-*/licenses "$out/transcribe/licenses"
echo "$out ready: $(du -sh "$out" | cut -f1)"
