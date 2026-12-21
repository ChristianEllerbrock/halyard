# Packaging

## macOS (.app and .dmg)

```sh
scripts/package-macos.sh              # this Mac's architecture
scripts/package-macos.sh --universal  # arm64 + x86_64 in one binary
```

Writes `dist/Halyard.app` and `dist/Halyard-<version>-<arch>.dmg` (the version is the
workspace's in `Cargo.toml`). The .dmg holds the app and an Applications link to drag it onto.

- **Signing:** ad-hoc by default. That runs on the Mac that built it; on another Mac,
  Gatekeeper blocks it until it is opened once with right-click → Open. For distribution, set
  `SIGN_IDENTITY` to a "Developer ID Application" identity (hardened runtime, timestamp) and
  `NOTARY_PROFILE` to a `xcrun notarytool store-credentials` profile to notarize and staple.
- **Icon:** `assets/Halyard.icns`, drawn by `scripts/make-icon.swift` (a sail hoisted by its
  halyard, in the One Dark colors). After changing the drawing, run `scripts/make-icon.sh`, which
  rebuilds the .icns and `assets/halyard-512.png`.
- **PATH:** an app started from Finder or the Dock gets only `/usr/bin:/bin:/usr/sbin:/sbin`.
  At startup the GUI asks the login shell (`$SHELL -l -i`) for its PATH and puts it first
  (`bin/halyard/src/shell_env.rs`), so `claude`, `grok`, `agy`, `copilot` and `git` are found as in a
  terminal. A shell that takes longer than 5 s is skipped.
- **Data:** the packaged app and the dev bundle (`target/bundle/Halyard.app`) share the bundle
  id `dev.halyard.app` and the data in `~/Library/Application Support/halyard`.
- **MCP registration:** (claude and copilot need none.) grok and agy are registered with the path of the running binary. After
  moving the app (for example into /Applications), use Settings → AIs → Connect again.

## Linux (AppImage)

```sh
scripts/package-linux.sh
```

Runs on Linux (x86_64 or aarch64) and writes `dist/Halyard-<version>-<arch>.AppImage`. Not yet
built or run on a Linux machine: expect a first round of fixes.

- **Build dependencies** (Debian/Ubuntu): `build-essential pkg-config libxkbcommon-dev
  libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev libxcb1-dev libfontconfig1-dev
  libfreetype-dev libvulkan-dev libzstd-dev`. At run time GPUI needs Vulkan (Mesa or the GPU
  driver) and an X11 or Wayland session.
- **appimagetool:** taken from `$APPIMAGETOOL`, from PATH, or downloaded once to
  `target/appimagetool-<arch>.AppImage`. It runs with `APPIMAGE_EXTRACT_AND_RUN=1`, so no FUSE
  is needed to build.
- **Desktop entry and icon:** `halyard.desktop` and `assets/halyard-512.png`. The window's
  `app_id` is `halyard`, matching the entry, so docks show the icon.
- **MCP registration:** inside an AppImage the binary lives in a mount that changes on every
  launch, so grok and agy are registered with the `.AppImage` file itself (`$APPIMAGE`). Moving
  that file means connecting again in Settings → AIs.
- **Data:** `$XDG_DATA_HOME/halyard` (`~/.local/share/halyard`); agents in
  `~/.config/halyard/agents.toml`.
- **PATH:** as on macOS, the GUI takes PATH from the login shell at startup, so CLIs installed
  through ~/.zshrc or ~/.bashrc are found when Halyard is started from an app launcher.
