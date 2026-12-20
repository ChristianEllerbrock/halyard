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
  (`bin/halyard/src/shell_env.rs`), so `claude`, `grok`, `agy` and `git` are found as in a
  terminal. A shell that takes longer than 5 s is skipped.
- **Data:** the packaged app and the dev bundle (`target/bundle/Halyard.app`) share the bundle
  id `dev.halyard.app` and the data in `~/Library/Application Support/halyard`.
- **MCP registration:** grok and agy are registered with the path of the running binary. After
  moving the app (for example into /Applications), use Settings → AIs → Connect again.

## Linux (AppImage)

Not written yet.
