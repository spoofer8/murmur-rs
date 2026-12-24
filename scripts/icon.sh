#!/bin/bash
# Makes every icon file from packaging/Murmur.icon, which opens in Icon Composer. Run it after changing the
# artwork and commit what it writes. Needs Xcode 26 or newer, and ImageMagick.
set -euo pipefail
cd "$(dirname "$0")/.."
art="$PWD/packaging/Murmur.icon" # both tools need the full path
ictool="$(xcode-select -p)/../Applications/Icon Composer.app/Contents/Executables/ictool"
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
draw() { "$ictool" "$art" --export-image --output-file "$2" --platform macOS --rendition Default --width "$1" --height "$1" --scale 1 >/dev/null; }
# Assets.car is the glass one, for macOS 26 and up; older versions use the .icns.
xcrun actool "$art" --compile "$tmp" --app-icon Murmur --output-partial-info-plist "$tmp/info.plist" \
  --platform macosx --minimum-deployment-target 14.4 >/dev/null
cp "$tmp/Assets.car" "$tmp/Murmur.icns" packaging/mac/
sizes=(16 20 24 32 40 48 64 256)
for n in "${sizes[@]}"; do draw "$n" "$tmp/$n.png"; done
(cd "$tmp" && magick "${sizes[@]/%/.png}" -depth 8 murmur.ico)
cp "$tmp/murmur.ico" packaging/windows/
magick "$tmp/256.png" -strip -depth 8 docs/murmur-mark.png
