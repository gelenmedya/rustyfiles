#!/usr/bin/env bash
# Builds a Debian package of rustyfiles (Linux x86_64 or aarch64) from this tree.
# Usage: packaging/linux/build-deb.sh [--skip-build]
# Output: dist/release/rustyfiles-<version>-linux-<arch>.deb
exec "$(dirname "$(readlink -f "$0")")/package.sh" --formats deb "$@"
