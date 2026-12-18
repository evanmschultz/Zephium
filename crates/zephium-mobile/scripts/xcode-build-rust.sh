#!/bin/sh
# Xcode "Build Rust Code" phase: builds the zephium-mobile static library for
# the platform Xcode is building and puts it where the project links it
# (Externals/arm64/<configuration>/libapp.a). It replaces `tauri ios
# xcode-script`, which only works while `tauri ios dev/build` runs, so plain
# xcodebuild (CI, archive, simulator) builds the app too.
set -eu

crate_dir=$(cd "$(dirname "$0")/.." && pwd)
root_dir=$(cd "$crate_dir/../.." && pwd)

case "${PLATFORM_NAME:?}" in
  iphonesimulator) target=aarch64-apple-ios-sim ;;
  iphoneos) target=aarch64-apple-ios ;;
  *) echo "error: unsupported platform ${PLATFORM_NAME}" >&2; exit 1 ;;
esac

case "${CONFIGURATION:?}" in
  release|Release) profile_flag=--release; profile_dir=release ;;
  *) profile_flag=; profile_dir=debug ;;
esac

target_dir=${CARGO_TARGET_DIR:-$root_dir/target}
clean_path="$crate_dir/tools:$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"

# Xcode exports SDKROOT and deployment targets for the iOS SDK; host build
# scripts and proc-macros must not see them, so every tool runs in a clean
# env. The tools/ folder carries the swift shim that the Tauri Swift package
# needs.
clean() {
  env -i HOME="$HOME" PATH="$clean_path" TMPDIR="${TMPDIR:-/tmp}" \
    ${DEVELOPER_DIR:+DEVELOPER_DIR="$DEVELOPER_DIR"} \
    ${CARGO_TARGET_DIR:+CARGO_TARGET_DIR="$CARGO_TARGET_DIR"} \
    ${RUSTC_WRAPPER:+RUSTC_WRAPPER="$RUSTC_WRAPPER"} \
    "$@"
}

# The chrome is embedded at compile time, and the content rules are bundle
# resources, so both exist before cargo and the resource copy run.
clean "$crate_dir/scripts/build-chrome.sh"
clean "$crate_dir/scripts/content-rules.sh"

env -i \
  HOME="$HOME" \
  PATH="$clean_path" \
  TMPDIR="${TMPDIR:-/tmp}" \
  ${DEVELOPER_DIR:+DEVELOPER_DIR="$DEVELOPER_DIR"} \
  ${CARGO_TARGET_DIR:+CARGO_TARGET_DIR="$CARGO_TARGET_DIR"} \
  ${RUSTC_WRAPPER:+RUSTC_WRAPPER="$RUSTC_WRAPPER"} \
  IPHONEOS_DEPLOYMENT_TARGET=17.0 \
  cargo build \
    --manifest-path "$root_dir/Cargo.toml" \
    --package zephium-mobile \
    --lib \
    --locked \
    --target "$target" \
    --features tauri/custom-protocol \
    $profile_flag

out_dir="${SRCROOT:?}/Externals/arm64/${CONFIGURATION}"
mkdir -p "$out_dir"
cp "$target_dir/$target/$profile_dir/libzephium_mobile.a" "$out_dir/libapp.a"
