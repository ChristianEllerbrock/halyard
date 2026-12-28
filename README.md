# Halyard

A desktop app that runs several AI coding agents side by side on your repository. You tell an
orchestrator AI what you want; it splits the work into tasks and hands them to worker agents,
each in its own git worktree. You follow them on a board, review the changes and decide what
gets merged.

- **Uses the AI tools you already have:** Claude Code, Grok, Antigravity (`agy`) and GitHub
  Copilot CLI, with your own accounts. Any of them can be the orchestrator or a worker.
- **Board, threads and diffs:** see what every agent does, send follow-ups, read the changes.
- **Auto-merge** is on for new projects; existing ones keep their setting, which you switch in Project settings. A merge with conflicts is never made.
- **Projects with several repositories:** one orchestrator for repositories that belong together, with one board and one settings page.
- **Notes:** write down bugs and ideas; the orchestrator picks them up when they fit.

I build Halyard mainly for my own work and add features as I need them.

## Install

Download the latest build from the Releases page: a `.dmg` for Macs with an Apple chip,
a `.deb` for Debian and Ubuntu (22.04 or newer) or an `.AppImage` for other Linux systems (both
x86_64). You also need git and at least one of the AI tools above,
installed and signed in.

- **macOS** blocks the app at first, because it is not signed with an Apple developer
  certificate. Open it once, then allow it in System Settings → Privacy & Security.
- **Linux, .deb:** `sudo apt install ./Halyard-*.deb`, then start Halyard from the app menu.
- **Linux, .AppImage:** make the file executable (`chmod +x Halyard-*.AppImage`) and start it.
- Linux needs a Vulkan driver.

**Updates:** Halyard asks GitHub for a newer build when it starts and every 6 hours, and then
shows "Update to build N & restart" in the footer. Nothing is downloaded or installed before you click.
You can turn the check off in Settings → About. Halyard itself sends nothing else anywhere; the AI
tools it starts talk to their own services.

Worker agents run without asking for permission by default. They work in their own worktrees,
but nothing technically keeps them inside: use Halyard with repositories and agents you trust.

## Build from source

```sh
scripts/linux-deps.sh   # Debian/Ubuntu only: system libraries
cargo run --release
```

`rustup` picks the right Rust version by itself. Packaging, branches and build numbers are
described in [docs/packaging.md](docs/packaging.md), the user interface in
[docs/ui-design.md](docs/ui-design.md).

## License

[MIT](LICENSE): use it, change it and build on it, also in commercial products.

The packages contain the license texts of all libraries in Halyard, in
`THIRD-PARTY-LICENSES.txt` (macOS: `Halyard.app/Contents/Resources`, Linux:
`usr/share/doc/halyard` inside the AppImage, `/usr/share/doc/halyard` with the .deb).
