#!/usr/bin/env bash
# Build the GPUI display backends and Servo renderer on hosted Ubuntu runners.
set -euo pipefail

sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  dpkg-dev desktop-file-utils pkg-config libfontconfig1-dev libfreetype-dev libwayland-dev libx11-xcb-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libxi6 libxtst6 \
  clang libclang-dev llvm cmake libegl-dev libgles-dev libgstreamer1.0-dev \
  libgstreamer-plugins-base1.0-dev libgstreamer-plugins-good1.0-dev libgstreamer-plugins-bad1.0-dev \
  gstreamer1.0-gl gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad gstreamer1.0-libav gstreamer1.0-pulseaudio gstreamer1.0-nice
