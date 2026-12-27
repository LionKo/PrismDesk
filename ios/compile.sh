#!/bin/bash
set -euo pipefail
work=$1
sdk=$2
case "$sdk" in
    iphoneos) platform=iOS; arch=arm64 ;;
    iphonesimulator) platform='iOS Simulator'; arch=$(uname -m) ;;
    *) exit 2 ;;
esac
bash ios/network.sh "$work" "$sdk" "$arch"
xcodebuild -quiet -project "$work/sdk/Moonlight.xcodeproj" -scheme Moonlight \
    -configuration Release -sdk "$sdk" -destination "generic/platform=$platform" \
    -derivedDataPath "$work/derived" ARCHS="$arch" IPHONEOS_DEPLOYMENT_TARGET=17.0 \
    DEVELOPMENT_TEAM= CODE_SIGNING_ALLOWED=NO CODE_SIGNING_REQUIRED=NO \
    CURRENT_PROJECT_VERSION="${GITHUB_RUN_NUMBER:-1}" build
