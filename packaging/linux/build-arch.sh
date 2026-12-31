#!/usr/bin/env bash
# Builds an Arch Linux package of rustyfiles (Linux x86_64 or aarch64) from this tree.
# Usage: packaging/linux/build-arch.sh [--skip-build]
# Output: dist/release/rustyfiles-<version>-linux-<arch>.pkg.tar.zst
exec "$(dirname "$(readlink -f "$0")")/package.sh" --formats archlinux "$@"
