#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(cat target/iphone/current-build)
bash ios/compile.sh "$work" iphonesimulator
device_id() {
    xcrun simctl list devices available -j | python3 -c '
import json, sys
for runtime, devices in sorted(json.load(sys.stdin)["devices"].items(), reverse=True):
    for device in devices:
        if ".iOS-" in runtime and device["name"].startswith("iPhone"):
            print(device["udid"])
            sys.exit(0)
sys.exit(1)'
}
if ! id=$(device_id); then
    xcodebuild -downloadPlatform iOS
    id=$(device_id)
fi
xcrun simctl bootstatus "$id" -b
xcrun simctl install "$id" "$work/derived/Build/Products/Release-iphonesimulator/PrismDesk.app"
app=io.github.lionko.prismdesk
launch=$(xcrun simctl launch "$id" "$app" --check-network)
echo "$launch"
sleep 6
kill -0 "${launch##* }"
xcrun simctl io "$id" screenshot target/iphone/home.png
data=$(xcrun simctl get_app_container "$id" "$app" data)
for i in {1..30}; do
    kill -0 "${launch##* }"
    state=$(cat "$data/tmp/network-check" 2>/dev/null || true)
    if [[ "$state" == ready ]]; then
        echo "Embedded tsnet returned a validated Tailscale login URL."
        exit 0
    fi
    if [[ "$state" == error ]]; then break; fi
    sleep 2
done
echo "Tailscale login not ready (state=$state)"
exit 1
