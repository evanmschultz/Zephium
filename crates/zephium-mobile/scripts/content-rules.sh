#!/bin/sh
# Puts the content-blocking rules into the app bundle's assets folder
# (gen/apple/assets/content-rules, which git ignores):
#   seed-webkit.json    WKContentRuleList JSON made from the bundled blocker seed
#   seed-webkit.sha256  its digest; the app names the compiled list after it
#   LICENSE-*.txt, NOTICE  the seed's license notices, which ship with it
# It does nothing when the rules are newer than the seed. Pass --force to
# make them again.
set -eu

crate_dir=$(cd "$(dirname "$0")/.." && pwd)
root_dir=$(cd "$crate_dir/../.." && pwd)
seed="$root_dir/assets/blocker-seed/v1"
out="$crate_dir/gen/apple/assets/content-rules"
rules="$out/seed-webkit.json"

if [ "${1:-}" != "--force" ] && [ -s "$rules" ] && [ -s "$out/seed-webkit.sha256" ] \
  && [ "$rules" -nt "$seed/release-seed.json" ]; then
  exit 0
fi

mkdir -p "$out"
(cd "$root_dir" && cargo xtask materialize-blocker-seed-webkit --output "$rules.tmp")
test -s "$rules.tmp"
mv "$rules.tmp" "$rules"
shasum -a 256 "$rules" | cut -d ' ' -f 1 > "$out/seed-webkit.sha256"
cp "$seed/LICENSE-CC-BY-SA-3.0.txt" "$seed/LICENSE-GPL-3.0.txt" "$seed/NOTICE" "$out/"
echo "content rules: $(wc -c < "$rules") bytes in $out"
