#!/usr/bin/env bash
# Builds an RPM of rustyfiles (Linux x86_64 or aarch64) from this tree.
# Usage: packaging/linux/build-rpm.sh [--skip-build]
# Output: dist/release/rustyfiles-<version>-linux-<arch>.rpm
exec "$(dirname "$(readlink -f "$0")")/package.sh" --formats rpm "$@"
