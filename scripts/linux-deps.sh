#!/usr/bin/env bash
# Install what building Halyard needs on Debian/Ubuntu (also used by the GitHub workflows).
set -euo pipefail
sudo apt-get update
sudo apt-get install -y build-essential clang pkg-config libxkbcommon-dev libxkbcommon-x11-dev \
  libwayland-dev libx11-xcb-dev libxcb1-dev libfontconfig1-dev libfreetype-dev libvulkan-dev \
  libzstd-dev libssl-dev
