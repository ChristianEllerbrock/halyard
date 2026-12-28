# Packaging

## Branches and builds

- Work happens on `develop` (directly or through feature branches). `main` only gets merges:
  `git switch main && git merge --no-ff develop && git push`.
- Every push to `main` publishes a release (`.github/workflows/release.yml`): checks, then a
  macOS .dmg for Apple chips and a Linux x86_64 .AppImage and .deb, tagged `build-<N>`. Its notes are
  the newest section of `CHANGELOG.md` (`scripts/release-notes.sh`), or the commits since the last
  build if that section is out already.
- **Failed release:** find the cause first. After a flaky test or a passing outage,
  `gh run rerun <run id> --failed` repeats the failed jobs on the same commit and keeps the build
  number; a new push to `main` uses the next one.
- **Changelog:** a change that users notice adds a line to "Next build" in `CHANGELOG.md`, in the
  same commit and in their words. Before merging into `main`, rename "Next build" to
  "Build N (date)" on `develop`; N is one more than the last run of the Release workflow
  (`gh run list --workflow release.yml --limit 1 --json number`). The first change after that
  starts a new "Next build". The app shows the file under Settings → What's new.
- **Build number instead of a version:** N goes up by one with every push to `main`. The
  workflow passes it as `HALYARD_BUILD_NUMBER`; About and `halyard --version` show it with the
  commit. Anything built elsewhere is a "development build". The version in `Cargo.toml` is not
  used.
- Pushes to `develop` and pull requests run the checks only (`ci.yml`). To try the packages
  before merging, run the Build workflow by hand on `develop` (`build.yml`).

## macOS (.app and .dmg)

```sh
scripts/package-macos.sh              # this Mac's architecture
scripts/package-macos.sh --universal  # arm64 + x86_64 in one binary
```

Writes `dist/Halyard.app` and `dist/Halyard-build-<N>-macos-<arch>.dmg` (`Halyard-dev-…`
without a build number). The .dmg holds the app and an Applications link to drag it onto.

- **Signing:** ad-hoc by default. That runs on the Mac that built it; on another Mac
  (or once downloaded), Gatekeeper blocks it: open it once, then allow it in System Settings →
  Privacy & Security → Open Anyway. The GitHub builds are signed this way too. For distribution, set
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

## Updates

`crates/update` finds, downloads and installs new builds; `crates/app/src/updater.rs` is its user
interface.

- **Check:** 10 s after the start and every 6 hours, `releases/latest` of the GitHub API (the
  setting `update.check` = `off` stops it). Development builds never check.
- **What it needs from a release:** the tag `build-<N>`, the file names the packaging scripts
  give, and the SHA-256 GitHub publishes for each file. Renaming any of these leaves installed
  builds without updates.
- **Safety:** https only, only files from this repository's releases, checksum, and the new
  program must start and print the expected build number before anything is replaced. The
  packages are not signed with a key of our own: whoever can publish releases in this repository
  can update every installation.
- **macOS:** the .app is swapped with the one from the .dmg (the old one comes back if that
  fails). **AppImage:** the file is replaced. **.deb:** `pkexec apt-get install`, so the system
  asks for the password. Anywhere else (not writable, started from the .dmg, built from source)
  the button opens the release page.
- **Try it:** in a debug build with `HALYARD_BUILD_NUMBER=1`, `HALYARD_UPDATE_URL=http://…`
  points to a server that answers `/latest` like the GitHub API. Released builds ignore it.

- **macOS:** releases are for Apple chips only since Build 3 (`…-macos-arm64.dmg`). Builds 1 and 2
  look for `…-macos-universal.dmg`, so on a Mac they only offer the release page: install Build 3
  by hand once.

## License texts

All packages contain Halyard's `LICENSE` and `THIRD-PARTY-LICENSES.txt`, written while
packaging by `scripts/third-party-licenses.py` from the libraries built in for that platform.
Packaging fails when a library has no license text and declares neither MIT nor Apache-2.0:
look its license up and teach the script about it.

Checked on 2026-12-21: everything is MIT, Apache-2.0 or similar, except two libraries under
MPL-2.0 (only changes to those libraries must be shared) and, on Linux only, KDE's Wayland
protocol descriptions under LGPL-2.1 (`wayland-protocols-plasma`, through GPUI).

## Linux (AppImage and .deb)

```sh
scripts/package-linux.sh
```

Runs on Linux (x86_64 or aarch64) and writes `dist/Halyard-build-<N>-linux-<arch>.AppImage`
and `.deb`. GitHub builds both on Ubuntu 22.04, then installs and starts them (`--version`) on
22.04 and 24.04. The .deb of Build 1 also runs on a real Linux desktop.

- **.deb:** the same files as in the AppImage, under `/usr`. `dpkg-shlibdeps` finds the packages
  of the linked libraries; those loaded while running (Vulkan, xkbcommon, Wayland) are listed in
  the script. Its version is the build number.

- **Build dependencies:** `scripts/linux-deps.sh` installs them on Debian/Ubuntu. At run time GPUI needs Vulkan (Mesa or the GPU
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
