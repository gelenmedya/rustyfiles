# shellcheck shell=bash
# Shared setup for the packaging scripts. Source it: `. "$ROOT/packaging/env.sh"`.
#
# Exports:
#   ROOT              workspace root
#   VERSION           [workspace.package] version from Cargo.toml (override: RUSTYFILES_VERSION)
#   DIST              output directory for release artifacts (default: $ROOT/dist/release)
#   BUILD_DATE        UTC build date, YYYY-MM-DD (override: RUSTYFILES_BUILD_DATE)
#   CARGO_TARGET_DIR  cargo's target dir (default: $ROOT/target)

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export ROOT

workspace_version() {
  awk '
    /^\[/ { in_pkg = ($0 == "[workspace.package]") ; next }
    in_pkg && $1 == "version" { gsub(/[" ]/, "", $3); print $3; exit }
  ' "$ROOT/Cargo.toml"
}

VERSION="${RUSTYFILES_VERSION:-$(workspace_version)}"
VERSION="${VERSION#v}"
if [[ -z "$VERSION" ]]; then
  echo "error: could not read [workspace.package] version from $ROOT/Cargo.toml" >&2
  exit 1
fi
export VERSION

DIST="${DIST:-$ROOT/dist/release}"
mkdir -p "$DIST"
export DIST

export BUILD_DATE="${RUSTYFILES_BUILD_DATE:-$(date -u +%Y-%m-%d)}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"

warn() {
  if [[ -n "${GITHUB_ACTIONS:-}" ]]; then echo "::warning::$*"; else echo "warning: $*" >&2; fi
}

# Files every package and archive carries.
copy_docs() {
  local dest="$1"
  install -d "$dest"
  for f in LICENSE README.md; do
    if [[ -f "$ROOT/$f" ]]; then cp "$ROOT/$f" "$dest/"; fi
  done
  cp "$ROOT/packaging/linux/copyright" "$dest/"
}
