#!/usr/bin/env bash
# Build Halyard.app and a .dmg in dist/.
#
#   scripts/package-macos.sh              # this Mac's architecture
#   scripts/package-macos.sh --universal  # arm64 + x86_64 in one binary
#
# Signing (scripts/sign-macos.sh chooses, see there): the "Halyard Self-Signed" certificate if a
# keychain has it, else ad-hoc. Either way other Macs block the app until it is allowed once in
# System Settings → Privacy & Security. With a Developer ID it is signed with the hardened
# runtime, and notarized too when a notarytool keychain profile is given:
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

# The release workflow sets the build number; without one it is a development build.
number="${HALYARD_BUILD_NUMBER:-}"
name="${number:+build-$number}"
name="${name:-dev}"
# Asked before the long build, so that a broken signing setup fails at once.
signing=$(scripts/sign-macos.sh --kind)
bundle_id="dev.halyard.app"
dist="dist"
app="$dist/Halyard.app"

if $universal; then
  arch="universal"
  targets=(aarch64-apple-darwin x86_64-apple-darwin)
  for t in "${targets[@]}"; do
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
  targets=("$(rustc -vV | sed -n 's/^host: //p')")
  cargo build --release -p halyard
  binary="target/release/halyard"
fi

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/halyard"
chmod +x "$app/Contents/MacOS/halyard"
cp LICENSE "$app/Contents/Resources/LICENSE.txt"
scripts/third-party-licenses.py "$app/Contents/Resources/THIRD-PARTY-LICENSES.txt" "${targets[@]}"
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
  <key>CFBundleVersion</key><string>${number:-0}</string>
  <key>CFBundleShortVersionString</key><string>${number:-0}</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

scripts/sign-macos.sh "$app"

dmg="$dist/Halyard-$name-macos-$arch.dmg"
staging=$(mktemp -d)
cp -R "$app" "$staging/"
ln -s /Applications "$staging/Applications"
rm -f "$dmg"
hdiutil create -quiet -volname "Halyard" -srcfolder "$staging" -ov -format UDZO "$dmg"
rm -rf "$staging"
# A signature on the .dmg itself only counts with a Developer ID.
if [ "$signing" = developer-id ]; then
  scripts/sign-macos.sh "$dmg"
fi

if [ -n "${NOTARY_PROFILE:-}" ] && [ "$signing" = developer-id ]; then
  xcrun notarytool submit "$dmg" --keychain-profile "$NOTARY_PROFILE" --wait
  xcrun stapler staple "$dmg"
fi

echo "$app"
echo "$dmg ($(du -h "$dmg" | cut -f1))"
