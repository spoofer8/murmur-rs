#!/bin/bash
# Releases the version in Cargo.toml. The Mac app is built, signed and notarised here, because the signing key
# stays on this Mac. Then the tag is pushed, and GitHub adds the Windows installer and publishes both together.
#   scripts/release.sh "What changed"
# Needs a Developer ID certificate, `xcrun notarytool store-credentials murmur`, and `gh auth login`.
set -euo pipefail
cd "$(dirname "$0")/.."
notes=${1:?usage: release.sh \"What changed\"}
stop() { echo "$1" >&2; exit 1; }
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
tag="v$version" dmg=dist/Murmur-RS-mac.dmg identity="${SIGN_IDENTITY:-Developer ID Application}"
[ -z "$(git status --porcelain)" ] || stop "Commit your changes first."
[ "$(git branch --show-current)" = main ] || stop "Switch to main first."
git fetch -q --tags origin
git merge-base --is-ancestor origin/main HEAD || stop "GitHub has changes you don't. Pull first."
! git rev-parse -q --verify "refs/tags/$tag" >/dev/null || stop "$tag exists already. Raise the version in Cargo.toml."
grep -q "\"FileVersion\", \"$version\"" packaging/windows/app.rc || stop "Put $version in packaging/windows/app.rc as well."

cargo test --locked
TIMESTAMP=--timestamp scripts/bundle-mac.sh
stage=$(mktemp -d); trap 'rm -rf "$stage"' EXIT
ditto "dist/Murmur RS.app" "$stage/Murmur RS.app"
ln -s /Applications "$stage/Applications"
hdiutil create -quiet -volname "Murmur RS" -srcfolder "$stage" -format UDZO -ov "$dmg"
codesign --sign "$identity" --timestamp "$dmg"
xcrun notarytool submit "$dmg" --keychain-profile murmur --wait | tee dist/notary.log
grep -q "status: Accepted" dist/notary.log || stop "Apple turned it down. See: xcrun notarytool log <id> --keychain-profile murmur"
xcrun stapler staple -q "$dmg"

git push origin main
gh release create "$tag" "$dmg" --draft --target main --title "Murmur RS $version" --notes "$notes"
git tag "$tag"
git push origin "$tag"
echo "GitHub is building the Windows installer and then publishes $tag. Watch it with: gh run watch"
