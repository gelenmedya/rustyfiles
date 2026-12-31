#!/usr/bin/env bash
# Builds a type-2 AppImage of rustyfiles (Linux x86_64 or aarch64) from this tree.
# Usage: packaging/linux/build-appimage.sh [--skip-build]
# Output: dist/release/rustyfiles-<version>-linux-<arch>.AppImage (+ .zsync)
exec "$(dirname "$(readlink -f "$0")")/package.sh" --formats appimage "$@"
