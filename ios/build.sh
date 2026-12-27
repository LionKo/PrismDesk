#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
out="$PWD/target/iphone"
mkdir -p "$out"
work=$(mktemp -d "$out/build.XXXXXX")
sdk="$work/sdk"
xcodebuild -version
git init -q "$sdk"
git -C "$sdk" fetch --depth=1 https://github.com/moonlight-stream/moonlight-ios.git "$(cat ios/upstream.txt)"
git -C "$sdk" checkout -q --detach FETCH_HEAD
git -C "$sdk" submodule update --init --recursive --depth=1
python3 "$sdk/setup-deps.py"
python3 ios/prepare.py "$sdk"
xcrun swift ios/icon.swift src-tauri/icons/icon.png "$sdk/Limelight/Images.xcassets"
printf '%s\n' "$work" > "$out/current-build"
bash ios/compile.sh "$work" iphoneos
mkdir "$work/Payload"
app="$work/Payload/PrismDesk.app"
ditto "$work/derived/Build/Products/Release-iphoneos/PrismDesk.app" "$app"
cp LICENSE "$app/PrismDesk-GPL.txt"
cp "$work/Tailscale-LICENSE.txt" "$app/"
cp "$sdk/LICENSE.txt" "$app/Moonlight-GPL.txt"
cp ios/NOTICE.txt "$app/NOTICE.txt"
plutil -lint "$app/Info.plist"
test "$(plutil -extract CFBundleDisplayName raw "$app/Info.plist")" = PrismDesk
test "$(plutil -extract CFBundleIdentifier raw "$app/Info.plist")" = io.github.lionko.prismdesk
test -s "$app/Assets.car"
xcrun lipo "$app/PrismDesk" -verify_arch arm64
xcrun vtool -show-build "$app/PrismDesk" | grep -Ei 'platform[[:space:]]+ios[[:space:]]*$'
cd "$work"
zip -qr PrismDesk.ipa Payload
unzip -tq PrismDesk.ipa
cp PrismDesk.ipa "$out/"
cd "$out"
shasum -a 256 PrismDesk.ipa | tee SHA256SUMS.txt
