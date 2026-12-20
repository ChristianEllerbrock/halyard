#!/usr/bin/env bash
# Render the app icon (scripts/make-icon.swift) and build assets/Halyard.icns and
# assets/halyard-512.png (for Linux).
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
swift scripts/make-icon.swift "$work/icon.png" >/dev/null

set_dir="$work/Halyard.iconset"
mkdir -p "$set_dir" assets
for s in 16 32 128 256 512; do
  sips -z $s $s "$work/icon.png" --out "$set_dir/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2))
  sips -z $d $d "$work/icon.png" --out "$set_dir/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$set_dir" -o assets/Halyard.icns
cp "$set_dir/icon_512x512.png" assets/halyard-512.png
echo assets/Halyard.icns
