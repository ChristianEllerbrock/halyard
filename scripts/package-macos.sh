#!/usr/bin/env bash
# Build Halyard.app and a .dmg in dist/.
#
#   scripts/package-macos.sh              # this Mac's architecture
#   scripts/package-macos.sh --universal  # arm64 + x86_64 in one binary
#
# Signing: ad-hoc by default (runs on this Mac; other Macs need right-click → Open once).
# With a Developer ID it is signed with the hardened runtime, and notarized too when a
# notarytool keychain profile is given:
#   SIGN_IDENTITY="Developer ID Application: …" NOTARY_PROFILE=halyard scripts/package-macos.sh
set -euo pipefail

cd "$(dirname "$0")/.."

universal=false
for arg in "$@"; do
  case "$arg" in
    --universal) universal=true ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
bundle_id="dev.halyard.app"
dist="dist"
app="$dist/Halyard.app"

if $universal; then
  arch="universal"
  for t in aarch64-apple-darwin x86_64-apple-darwin; do
    rustup target add "$t" >/dev/null
    cargo build --release -p halyard --target "$t"
  done
  bin_tmp=$(mktemp)
  lipo -create -output "$bin_tmp" \
    target/aarch64-apple-darwin/release/halyard \
    target/x86_64-apple-darwin/release/halyard
  binary="$bin_tmp"
else
  arch=$(uname -m)
  cargo build --release -p halyard
  binary="target/release/halyard"
fi

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/halyard"
chmod +x "$app/Contents/MacOS/halyard"
if [ -f assets/Halyard.icns ]; then
  cp assets/Halyard.icns "$app/Contents/Resources/Halyard.icns"
fi

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Halyard</string>
  <key>CFBundleDisplayName</key><string>Halyard</string>
  <key>CFBundleIdentifier</key><string>$bundle_id</string>
  <key>CFBundleExecutable</key><string>halyard</string>
  <key>CFBundleIconFile</key><string>Halyard</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

identity="${SIGN_IDENTITY:--}"
if [ "$identity" = "-" ]; then
  codesign --force --deep --sign - "$app"
else
  codesign --force --deep --options runtime --timestamp --sign "$identity" "$app"
fi
codesign --verify --deep --strict "$app"

dmg="$dist/Halyard-$version-$arch.dmg"
staging=$(mktemp -d)
cp -R "$app" "$staging/"
ln -s /Applications "$staging/Applications"
rm -f "$dmg"
hdiutil create -quiet -volname "Halyard $version" -srcfolder "$staging" -ov -format UDZO "$dmg"
rm -rf "$staging"
if [ "$identity" != "-" ]; then
  codesign --force --sign "$identity" "$dmg"
fi

if [ -n "${NOTARY_PROFILE:-}" ] && [ "$identity" != "-" ]; then
  xcrun notarytool submit "$dmg" --keychain-profile "$NOTARY_PROFILE" --wait
  xcrun stapler staple "$dmg"
fi

echo "$app"
echo "$dmg ($(du -h "$dmg" | cut -f1))"
