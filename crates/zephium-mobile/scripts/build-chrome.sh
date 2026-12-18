#!/bin/sh
# Builds the mobile chrome (Svelte, in frame/) into frame/dist-mobile, which
# tauri.conf.json embeds. The Xcode build phase and `tauri ios build` run it.
set -eu

crate_dir=$(cd "$(dirname "$0")/.." && pwd)
root_dir=$(cd "$crate_dir/../.." && pwd)

pnpm --dir "$root_dir/frame" exec vite build --config vite.mobile.config.ts --logLevel warn
