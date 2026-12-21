#!/usr/bin/env bash
# Build dist/Halyard-build-<N>-linux-<arch>.AppImage and .deb (or Halyard-dev-…). Run on Linux
# (x86_64 or aarch64), the .deb part on Debian/Ubuntu.
#
#   scripts/package-linux.sh
#
# Needs the GPUI build dependencies (scripts/linux-deps.sh installs them on Debian/Ubuntu) and appimagetool: on PATH, in $APPIMAGETOOL, or downloaded to target/appimagetool here.
set -euo pipefail

cd "$(dirname "$0")/.."

if [ "$(uname -s)" != "Linux" ]; then
  echo "package-linux.sh runs on Linux (this is $(uname -s))" >&2
  exit 1
fi

# The release workflow sets the build number; without one it is a development build.
number="${HALYARD_BUILD_NUMBER:-}"
name="${number:+build-$number}"
name="${name:-dev}"
arch=$(uname -m)
dist="dist"
appdir="target/Halyard.AppDir"

cargo build --release -p halyard

rm -rf "$appdir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/share/applications" \
  "$appdir/usr/share/icons/hicolor/512x512/apps"
cp target/release/halyard "$appdir/usr/bin/halyard"
cp assets/halyard-512.png "$appdir/usr/share/icons/hicolor/512x512/apps/halyard.png"
cp assets/halyard-512.png "$appdir/halyard.png"
mkdir -p "$appdir/usr/share/doc/halyard"
cp LICENSE "$appdir/usr/share/doc/halyard/LICENSE.txt"
scripts/third-party-licenses.py "$appdir/usr/share/doc/halyard/THIRD-PARTY-LICENSES.txt" \
  "$(rustc -vV | sed -n 's/^host: //p')"
ln -s halyard.png "$appdir/.DirIcon"

# app_id "halyard" in the window options matches this file's name (StartupWMClass for X11).
cat > "$appdir/usr/share/applications/halyard.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Halyard
Comment=Orchestrate AI coding agents across git worktrees
Exec=halyard %f
Icon=halyard
Terminal=false
Categories=Development;
StartupWMClass=halyard
DESKTOP
cp "$appdir/usr/share/applications/halyard.desktop" "$appdir/halyard.desktop"
echo "X-AppImage-Version=$name" >> "$appdir/halyard.desktop"

# AppRun: start the binary with the arguments given (also `halyard mcp-stdio` for the
# agent CLIs, which run the .AppImage itself).
cat > "$appdir/AppRun" <<'APPRUN'
#!/bin/sh
here="$(dirname "$(readlink -f "$0")")"
exec "$here/usr/bin/halyard" "$@"
APPRUN
chmod +x "$appdir/AppRun"

tool="${APPIMAGETOOL:-}"
if [ -z "$tool" ]; then
  if command -v appimagetool >/dev/null; then
    tool=appimagetool
  else
    tool="target/appimagetool-$arch.AppImage"
    if [ ! -x "$tool" ]; then
      echo "downloading appimagetool to $tool"
      curl -fL -o "$tool" \
        "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-$arch.AppImage"
      chmod +x "$tool"
    fi
  fi
fi

mkdir -p "$dist"
out="$dist/Halyard-$name-linux-$arch.AppImage"
# APPIMAGE_EXTRACT_AND_RUN: appimagetool works without FUSE (containers, CI).
ARCH="$arch" APPIMAGE_EXTRACT_AND_RUN=1 "$tool" --no-appstream "$appdir" "$out"
echo "$out ($(du -h "$out" | cut -f1))"

# The .deb: the same files under /usr, installed and removed by the system's package manager.
pkg="target/deb"
rm -rf "$pkg"
mkdir -p "$pkg/root/DEBIAN" "$pkg/debian"
cp -R "$appdir/usr" "$pkg/root/usr"
mv "$pkg/root/usr/share/doc/halyard/LICENSE.txt" "$pkg/root/usr/share/doc/halyard/copyright"
# The libraries the program is linked to, as packages. dpkg-shlibdeps wants a source package
# around it, hence the empty control file.
echo "Source: halyard" > "$pkg/debian/control"
libs=$(cd "$pkg" && dpkg-shlibdeps -O root/usr/bin/halyard | sed -n 's/^shlibs:Depends=//p')
[ -n "$libs" ] || { echo "no library packages found" >&2; exit 1; }
# Loaded while running, so not in that list: Vulkan, the keyboard and window system libraries.
# git does the work; the certificates are for looking for updates.
extra="libvulkan1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, git, ca-certificates"
cat > "$pkg/root/DEBIAN/control" <<CONTROL
Package: halyard
Version: ${number:-0~dev}
Architecture: $(dpkg --print-architecture)
Maintainer: Halyard <ChristianEllerbrock@users.noreply.github.com>
Installed-Size: $(du -sk "$pkg/root/usr" | cut -f1)
Depends: $libs, $extra
Recommends: mesa-vulkan-drivers, pkexec | policykit-1
Section: devel
Priority: optional
Homepage: https://github.com/ChristianEllerbrock/halyard
Description: Orchestrate AI coding agents across git worktrees
 Runs several AI coding agents side by side on a repository, each in its own
 git worktree, with a board, their conversations and reviews of the changes.
CONTROL
find "$pkg/root" -type d -exec chmod 755 {} +
find "$pkg/root/usr" -type f -exec chmod 644 {} +
chmod 755 "$pkg/root/usr/bin/halyard"
deb="$dist/Halyard-$name-linux-$arch.deb"
dpkg-deb --root-owner-group --build "$pkg/root" "$deb"
echo "$deb ($(du -h "$deb" | cut -f1))"
