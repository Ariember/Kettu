#!/usr/bin/env bash
# Build the X11 and Wayland backends on the hosted Ubuntu runners.
set -euo pipefail

sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  dpkg-dev desktop-file-utils pkg-config libfontconfig1-dev libfreetype-dev libwayland-dev libx11-xcb-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwebkit2gtk-4.1-dev libxi6 libxtst6
