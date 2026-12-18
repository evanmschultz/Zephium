#!/bin/bash
# Pairs an iPhone or iPad with Zephium on this Mac and shows the pairing link
# as a QR code. Point the device's Camera at the code and tap the Zephium
# banner; the app asks before it pairs. The link holds the device's secret:
# this script never prints it or passes it as an argument, and it removes the
# code image when the preview closes.
#
# Usage: crates/zephium-sync/scripts/pair-qr.sh DEVICE-NAME [--data-dir DIR]
#   DEVICE-NAME  a new name for the device, such as iphone or ipad
#   --data-dir   the Zephium data folder; by default the release app's
#                (~/Library/Application Support/app.zephium)
set -euo pipefail

usage() {
  echo "usage: $0 DEVICE-NAME [--data-dir DIR]" >&2
  exit 2
}

script_dir=$(cd "$(dirname "$0")" && pwd)
repo_dir=$(cd "$script_dir/../../.." && pwd)

name=${1:-}
case "$name" in
  '' | -*) usage ;;
esac
shift
data_args=()
while [ $# -gt 0 ]; do
  case "$1" in
    --data-dir)
      [ $# -ge 2 ] || usage
      data_args=(--data-dir "$2")
      shift 2
      ;;
    *) usage ;;
  esac
done

target_dir=${CARGO_TARGET_DIR:-$repo_dir/target}
bin="$target_dir/release/zephium-sync"
if [ ! -x "$bin" ]; then
  echo "Building zephium-sync (release) once..." >&2
  cargo build --manifest-path "$repo_dir/Cargo.toml" -p zephium-sync --release --locked >&2
fi

umask 077
work=$(mktemp -d "${TMPDIR:-/tmp}/zephium-pair.XXXXXX")
chmod 700 "$work"
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM HUP

# The link is read into a variable and handed on through a pipe only. The
# pair command's own advice (paste the link) does not apply here, so its
# messages are shown only when it fails.
if ! link=$("$bin" ${data_args[@]+"${data_args[@]}"} pair --name "$name" 2> "$work/pair.err"); then
  cat "$work/pair.err" >&2
  if grep -q "already paired" "$work/pair.err"; then
    echo "Use a new name, or unpair the old device first: $bin ${data_args[*]:-}${data_args[*]:+ }revoke $name" >&2
  fi
  exit 1
fi

code="$work/pair.png"
if ! printf '%s' "$link" | /usr/bin/swift "$script_dir/qr.swift" "$code"; then
  unset link
  echo "error: the QR code was not made; $name is paired but has no code." >&2
  echo "Unpair it with: $bin ${data_args[*]:-}${data_args[*]:+ }revoke $name" >&2
  exit 1
fi
unset link

echo "Point your iPhone or iPad Camera at the QR code and tap the Zephium banner; close the preview once Zephium says it is paired."
qlmanage -p "$code" > /dev/null 2>&1
