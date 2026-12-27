#!/bin/bash
set -euo pipefail
work=$1
sdk=$2
case "$sdk" in
    iphoneos) triple=arm64-apple-ios17.0 ;;
    iphonesimulator) triple=arm64-apple-ios17.0-simulator ;;
    *) exit 2 ;;
esac
cd core-net
flags="-isysroot $(xcrun --sdk "$sdk" --show-sdk-path) -target $triple"
export GOOS=ios GOARCH=arm64 CGO_ENABLED=1
export CC="$(xcrun --sdk "$sdk" -f clang)" CGO_CFLAGS="$flags" CGO_LDFLAGS="$flags"
go build -mod=readonly -tags ts_omit_logtail -trimpath -buildmode=c-archive \
    -o "$work/sdk/pd-$sdk.a" relay.go mobile.go mobile_export.go
if [[ "$sdk" == iphoneos ]]; then
    cp "$(go env GOMODCACHE)/tailscale.com@$(go list -m -f '{{.Version}}' tailscale.com)/LICENSE" "$work/Tailscale-LICENSE.txt"
fi
