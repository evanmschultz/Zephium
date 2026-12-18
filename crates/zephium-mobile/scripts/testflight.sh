#!/bin/bash
# Builds the signed Zephium iPhone and iPad app for the App Store, checks the
# .ipa, and uploads it to TestFlight. Run it on the owner's Mac; CI never
# signs or uploads.
#
# Needs these in the environment (names only; the script never prints them
# and never opens the key file):
#   APPLE_API_KEY           App Store Connect API key id
#   APPLE_API_ISSUER        App Store Connect issuer id
#   APPLE_API_KEY_PATH      path of the AuthKey_<id>.p8 file
#   APPLE_DEVELOPMENT_TEAM  Apple developer team id
# Optional:
#   BUILD_NUMBER            CFBundleVersion of this upload (default: UTC Unix seconds)
#
# Usage: crates/zephium-mobile/scripts/testflight.sh [--no-upload | --dry-run]
#   --no-upload  build, export and check the .ipa; upload nothing
#   --dry-run    print the commands and run none of them
set -euo pipefail

mode=upload
case "${1:-}" in
  "") ;;
  --no-upload) mode=no-upload ;;
  --dry-run) mode=dry-run ;;
  *) echo "usage: $0 [--no-upload | --dry-run]" >&2; exit 2 ;;
esac

crate_dir=$(cd "$(dirname "$0")/.." && pwd)
root_dir=$(cd "$crate_dir/../.." && pwd)
apple_dir="$crate_dir/gen/apple"
bundle_id=com.evanmschultz.zephium

for name in APPLE_API_KEY APPLE_API_ISSUER APPLE_API_KEY_PATH APPLE_DEVELOPMENT_TEAM; do
  if [ -z "${!name:-}" ]; then
    echo "error: $name is not set" >&2
    exit 1
  fi
done
if [ ! -f "$APPLE_API_KEY_PATH" ]; then
  echo "error: APPLE_API_KEY_PATH does not name a file" >&2
  exit 1
fi

# One whole number: CFBundleVersion takes at most three dot-separated
# integers, and Tauri's --build-number would add a fourth part.
build_number=${BUILD_NUMBER:-$(date -u +%s)}
case "$build_number" in
  '' | *[!0-9]*) echo "error: BUILD_NUMBER must be a whole number" >&2; exit 1 ;;
esac

run() {
  if [ "$mode" = dry-run ]; then
    printf '+'
    printf ' %q' "$@"
    printf '\n'
  else
    "$@"
  fi
}

work=$(mktemp -d)
chmod 700 "$work"

# The Tauri build writes the team id, the build number and its merged
# Info.plist into these tracked files; they are put back as they were.
tracked=(
  "zephium-mobile.xcodeproj/project.pbxproj"
  "zephium-mobile_iOS/Info.plist"
  "ExportOptions.plist"
)
mkdir -p "$work/kept"
for path in "${tracked[@]}"; do
  mkdir -p "$work/kept/$(dirname "$path")"
  cp -p "$apple_dir/$path" "$work/kept/$path"
done
restore() {
  for path in "${tracked[@]}"; do
    cp -p "$work/kept/$path" "$apple_dir/$path"
  done
  rm -rf "$work"
}
trap restore EXIT

# No upload of a build whose release form has not started: a debug build can
# survive faults that end an optimized one at launch.
if [ "$mode" = upload ]; then
  "$crate_dir/scripts/release-smoke.sh"
fi

# The swift shim in tools/ is needed by the Tauri Swift package on Xcode 27.
export PATH="$crate_dir/tools:$PATH"

# The build signs through this Mac's Xcode account: Tauri hands an API key
# found in the environment to xcodebuild, and that key has no access to
# cloud-managed distribution certificates. The key is for the upload alone.
# The chrome and the content rules are built by the Xcode phase.
cd "$crate_dir"
started=$(date +%s)
run env -u APPLE_API_KEY -u APPLE_API_ISSUER -u APPLE_API_KEY_PATH \
  "$root_dir/desktop/node_modules/.bin/tauri" ios build \
  --ci \
  --target aarch64 \
  --export-method app-store-connect \
  --config "{\"bundle\":{\"iOS\":{\"bundleVersion\":\"$build_number\"}}}"

if [ "$mode" = dry-run ]; then
  ipa="$apple_dir/build/arm64/Zephium.ipa"
else
  ipa=
  while IFS= read -r found; do
    if [ "$(stat -f %m "$found")" -ge "$started" ]; then
      ipa=$found
    fi
  done < <(find "$apple_dir/build" -name '*.ipa' -type f -print)
  if [ -z "$ipa" ]; then
    echo "error: this build made no .ipa under $apple_dir/build" >&2
    exit 1
  fi
fi
echo "ipa: $ipa"

# Checks the .ipa before it leaves the Mac: the bundle id, the build number,
# and a distribution signature (get-task-allow is only in development ones).
check_ipa() {
  local unpacked="$work/unpacked" app info entitlements allow
  mkdir -p "$unpacked"
  unzip -q "$ipa" -d "$unpacked"
  app=$(find "$unpacked/Payload" -maxdepth 1 -name '*.app' -type d -print | head -n 1)
  if [ -z "$app" ]; then
    echo "error: the .ipa holds no app" >&2
    return 1
  fi
  info="$app/Info.plist"
  if [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$info")" != "$bundle_id" ]; then
    echo "error: the app's bundle id is not $bundle_id" >&2
    return 1
  fi
  if [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$info")" != "$build_number" ]; then
    echo "error: the app's CFBundleVersion is not $build_number" >&2
    return 1
  fi
  codesign --verify --strict "$app"
  entitlements="$work/entitlements.plist"
  codesign -d --entitlements - --xml "$app" > "$entitlements" 2>/dev/null
  allow=$(/usr/libexec/PlistBuddy -c 'Print :get-task-allow' "$entitlements" 2>/dev/null || echo false)
  if [ "$allow" = true ]; then
    echo "error: the app is signed for development (get-task-allow is true)" >&2
    return 1
  fi
  echo "checked: $bundle_id, build $build_number, distribution signature"
}
run check_ipa

if [ "$mode" = no-upload ]; then
  echo "--no-upload: built and checked, not uploaded"
  exit 0
fi

run xcrun altool --upload-package "$ipa" \
  --api-key "$APPLE_API_KEY" \
  --api-issuer "$APPLE_API_ISSUER" \
  --p8-file-path "$APPLE_API_KEY_PATH"
