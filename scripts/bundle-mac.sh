#!/bin/bash
# Builds dist/Murmur RS.app and signs it. The identity, bundle ID and executable name must stay the same,
# or macOS forgets the permissions you granted.
set -euo pipefail
cd "$(dirname "$0")/.."
identity="${SIGN_IDENTITY:-Developer ID Application}"
timestamp="${TIMESTAMP:---timestamp=none}" # a release needs Apple's: TIMESTAMP=--timestamp
[ -d vendor-bin/mac/transcribe ] || scripts/fetch-engines.sh mac
cargo build --locked --release
app="dist/Murmur RS.app/Contents"
rm -rf "dist/Murmur RS.app"
mkdir -p "$app/MacOS" "$app/Frameworks" "$app/Resources"
cp packaging/mac/Info.plist "$app/"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
plutil -replace CFBundleShortVersionString -string "$version" "$app/Info.plist"
plutil -replace CFBundleVersion -string "$version" "$app/Info.plist"
cp target/release/murmur-rs "$app/MacOS/"
cp packaging/mac/Murmur.icns packaging/mac/Assets.car "$app/Resources/"
cp -R packaging/licenses "$app/Resources/licenses"
cp -R vendor-bin/mac/transcribe vendor-bin/mac/llama "$app/Frameworks/"
# Only signed code may live in Frameworks.
[ -d "$app/Frameworks/transcribe/licenses" ] && mv "$app/Frameworks/transcribe/licenses" "$app/Resources/licenses/transcribe"
find "$app/Frameworks" -type f -print0 | xargs -0 codesign --force --options runtime "$timestamp" --sign "$identity"
codesign --force --options runtime "$timestamp" --entitlements packaging/mac/entitlements.plist --sign "$identity" "dist/Murmur RS.app"
codesign --verify --strict --deep "dist/Murmur RS.app"
du -sh "dist/Murmur RS.app"
