#!/bin/bash
# Builds the release configuration for the simulator, launches it on one
# booted simulator and fails unless the app is still running after a wait.
# The upload script runs this first: a debug build can survive faults that
# end an optimized build at launch.
#
# Usage: crates/zephium-mobile/scripts/release-smoke.sh [simulator udid]
#   With no udid, the first booted simulator is used.
set -euo pipefail

crate_dir=$(cd "$(dirname "$0")/.." && pwd)
bundle_id=com.evanmschultz.zephium
wait_seconds=20

udid=${1:-}
if [ -z "$udid" ]; then
  udid=$(xcrun simctl list devices booted | sed -n 's/.*(\([0-9A-F-]\{36\}\)) (Booted).*/\1/p' | head -n 1)
fi
if [ -z "$udid" ]; then
  echo "error: no booted simulator; boot one or pass its udid" >&2
  exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

export PATH="$crate_dir/tools:$PATH"
xcodebuild -project "$crate_dir/gen/apple/zephium-mobile.xcodeproj" \
  -scheme zephium-mobile_iOS -configuration release -sdk iphonesimulator \
  -destination 'generic/platform=iOS Simulator' -derivedDataPath "$work/dd" \
  build CODE_SIGNING_ALLOWED=NO > "$work/build.log" 2>&1 || {
  tail -n 40 "$work/build.log" >&2
  echo "error: the release simulator build failed" >&2
  exit 1
}
app="$work/dd/Build/Products/release-iphonesimulator/Zephium.app"

xcrun simctl terminate "$udid" "$bundle_id" > /dev/null 2>&1 || true
xcrun simctl install "$udid" "$app"
launched=$(xcrun simctl launch "$udid" "$bundle_id")
pid=${launched##*: }
case "$pid" in
  '' | *[!0-9]*) echo "error: the launch gave no process id" >&2; exit 1 ;;
esac

sleep "$wait_seconds"
if ! kill -0 "$pid" 2> /dev/null; then
  echo "error: the release build ended within $wait_seconds s of launch on $udid" >&2
  exit 1
fi
echo "release smoke: running after $wait_seconds s on $udid (pid $pid)"
