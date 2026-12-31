#!/usr/bin/env bash
# Build and package rustyfiles for Linux (<arch> is x86_64 or aarch64):
#
#   $DIST/rustyfiles-<version>-linux-<arch>.AppImage         any distro with glibc >= the build host's
#   $DIST/rustyfiles-<version>-linux-<arch>.AppImage.zsync   delta updates (needs zsyncmake)
#   $DIST/rustyfiles-<version>-linux-<arch>.deb              Debian, Ubuntu, Mint, Pop!_OS, ...
#   $DIST/rustyfiles-<version>-linux-<arch>.rpm              Fedora, openSUSE, RHEL, ...
#   $DIST/rustyfiles-<version>-linux-<arch>.pkg.tar.zst      Arch Linux
#   $DIST/rustyfiles-<version>-linux-<arch>.tar.gz           plain FHS-style tree (bin/, share/)
#
# Usage: packaging/linux/package.sh [--skip-build] [--formats "appimage deb rpm archlinux tar"]
#
# Needs: cargo and the Linux build setup from the README (libxcb/xkbcommon/freetype/fontconfig
# headers); dpkg-deb for deb, rpmbuild for rpm, nfpm for archlinux, objdump (binutils), curl and
# sha256sum. AppImage tooling is downloaded at verified pins into $CARGO_TARGET_DIR. Build on an
# old distro (CI: Ubuntu 20.04, glibc 2.30) so the binary runs on newer ones. Optional:
# desktop-file-validate, appstreamcli, zsyncmake (the zsync package) for the AppImage's .zsync.
# --skip-build packages $CARGO_TARGET_DIR/release/rustyfiles as is.
set -euo pipefail
# Packaged files and directories get 644/755 whatever the caller's umask.
umask 022
HERE="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
# shellcheck source=../env.sh
. "$HERE/../env.sh"
DIST="$(cd "$DIST" && pwd)"

# The window's app id, the .desktop file and the icon name.
APP_ID=com.rustyfiles.linux

SKIP_BUILD=0
FORMATS="appimage deb rpm archlinux tar"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --skip-build) SKIP_BUILD=1; shift ;;
    --formats) FORMATS="$2"; shift 2 ;;
    -h | --help) sed -n '2,20p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

ARCH="$(uname -m)"
case "$ARCH" in
  x86_64) PKG_ARCH=amd64 ;;
  aarch64 | arm64) ARCH=aarch64; PKG_ARCH=arm64 ;;
  *) echo "unsupported architecture $ARCH" >&2; exit 2 ;;
esac
BASENAME="rustyfiles-$VERSION-linux-$ARCH"

echo "==> rustyfiles $VERSION for Linux $ARCH ($FORMATS)"

if [[ "$SKIP_BUILD" = 0 ]]; then
  (cd "$ROOT" && cargo build --release --locked -p rf-app --bin rustyfiles)
fi
BIN="$CARGO_TARGET_DIR/release"
[[ -x "$BIN/rustyfiles" ]] || { echo "error: $BIN/rustyfiles not found (build it or drop --skip-build)" >&2; exit 1; }

WORK="$CARGO_TARGET_DIR/linux-package"
STAGE="$WORK/root"
rm -rf "$WORK"
mkdir -p "$WORK"

# ---- stage an FHS tree (shared by every format) -------------------------------------------------
install -Dm755 "$BIN/rustyfiles" "$STAGE/usr/bin/rustyfiles"
strip "$STAGE/usr/bin/rustyfiles" 2>/dev/null || true
install -Dm644 "$HERE/$APP_ID.desktop" "$STAGE/usr/share/applications/$APP_ID.desktop"
mkdir -p "$STAGE/usr/share/metainfo"
sed -e "s/@VERSION@/$VERSION/g" -e "s/@DATE@/$BUILD_DATE/g" \
  "$HERE/$APP_ID.metainfo.xml.in" >"$STAGE/usr/share/metainfo/$APP_ID.metainfo.xml"
install -Dm644 "$ROOT/crates/rf-app/assets/rustyfiles.png" "$STAGE/usr/share/icons/hicolor/256x256/apps/rustyfiles.png"
install -Dm644 "$ROOT/crates/rf-app/assets/rustyfiles.svg" "$STAGE/usr/share/icons/hicolor/scalable/apps/rustyfiles.svg"
# The app id names the icon in Flatpak/desktop menus; keep the plain name too (the app writes it).
install -Dm644 "$ROOT/crates/rf-app/assets/rustyfiles.png" "$STAGE/usr/share/icons/hicolor/256x256/apps/$APP_ID.png"
install -Dm644 "$ROOT/crates/rf-app/assets/rustyfiles.svg" "$STAGE/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg"
copy_docs "$STAGE/usr/share/doc/rustyfiles"

if command -v desktop-file-validate >/dev/null; then
  desktop-file-validate "$STAGE/usr/share/applications/$APP_ID.desktop"
fi
if command -v appstreamcli >/dev/null; then
  appstreamcli validate --no-net --explain "$STAGE/usr/share/metainfo/$APP_ID.metainfo.xml" || true
fi

has() { case " $FORMATS " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }

# ---- .tar.gz (FHS tree; also the source of the Flatpak bundle) ----------------------------------
if has tar; then
  mkdir -p "$WORK/tar/$BASENAME"
  cp -a "$STAGE/usr/." "$WORK/tar/$BASENAME/"
  tar -C "$WORK/tar" -czf "$DIST/$BASENAME.tar.gz" "$BASENAME"
  echo "wrote $DIST/$BASENAME.tar.gz"
fi

# ---- .deb ---------------------------------------------------------------------------------------
if has deb; then
  command -v dpkg-deb >/dev/null || { echo "error: dpkg-deb not found" >&2; exit 1; }
  # Debian versions order a pre-release before the final release with '~' (1.3.0~beta.1 < 1.3.0).
  DEBVER="${VERSION/-/\~}"
  DEBSTAGE="$WORK/deb/rustyfiles_${DEBVER}_${PKG_ARCH}"
  mkdir -p "$DEBSTAGE/DEBIAN"
  cp -a "$STAGE/usr" "$DEBSTAGE/usr"
  SIZE="$(du -sk "$DEBSTAGE/usr" | cut -f1)"
  cat >"$DEBSTAGE/DEBIAN/control" <<EOF
Package: rustyfiles
Version: ${DEBVER}
Architecture: ${PKG_ARCH}
Maintainer: Moses Olabhele Esangbedo <mesangbedo@gmail.com>
Installed-Size: ${SIZE}
Depends: libc6, libgcc-s1, libxcb1, libxau6, libxdmcp6, libxcb-xkb1, libxkbcommon0, libxkbcommon-x11-0, libbsd0, libmd0, libvulkan1, mesa-vulkan-drivers | vulkan-icd, libwayland-client0, libwayland-egl1, libegl1, fontconfig, fonts-dejavu-core | fonts-noto-core | fonts-liberation2 | fonts-liberation
Recommends: libglib2.0-bin, xdg-utils, gvfs-backends
Section: utils
Priority: optional
Homepage: https://github.com/gelenmedya/rustyfiles
Description: A file manager that never waits on the disk
  Tabs, dual panes, archives that open like folders and a preview on Space.
  Written from scratch in Rust, for Windows and macOS; Linux port in progress.
EOF
  dpkg-deb --root-owner-group --build "$DEBSTAGE" "$DIST/$BASENAME.deb"
  echo "wrote $DIST/$BASENAME.deb"
fi

# ---- .rpm ---------------------------------------------------------------------------------------
if has rpm; then
  command -v rpmbuild >/dev/null || { echo "error: rpmbuild not found (package rpm)" >&2; exit 1; }
  # RPM orders a pre-release before the final release with '~' (1.3.0~beta.1 < 1.3.0).
  RPMVER="${VERSION/-/\~}"
  TOP="$WORK/rpmbuild"
  mkdir -p "$TOP"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}
  install -m 755 "$STAGE/usr/bin/rustyfiles" "$TOP/SOURCES/rustyfiles"
  install -m 644 "$HERE/$APP_ID.desktop" "$TOP/SOURCES/rustyfiles.desktop"
  install -m 644 "$ROOT/crates/rf-app/assets/rustyfiles.png" "$TOP/SOURCES/rustyfiles.png"
  install -m 644 "$ROOT/crates/rf-app/assets/rustyfiles.svg" "$TOP/SOURCES/rustyfiles.svg"
  install -m 644 "$HERE/copyright" "$TOP/SOURCES/copyright"
  cp "$HERE/rustyfiles.spec" "$TOP/SPECS/rustyfiles.spec"
  RPMBUILD_EXTRA=()
  if [[ -n "${RPM_DIST:-}" ]]; then
    RPMBUILD_EXTRA=(--define "dist $RPM_DIST")
  fi
  rpmbuild -bb --quiet \
    --define "_topdir $TOP" \
    --define "rfver $RPMVER" \
    "${RPMBUILD_EXTRA[@]}" \
    "$TOP/SPECS/rustyfiles.spec"
  RPM_FILE="$(find "$TOP/RPMS" -name '*.rpm' -print -quit)"
  [[ -n "$RPM_FILE" ]] || { echo "error: rpmbuild wrote no rpm" >&2; exit 1; }
  cp "$RPM_FILE" "$DIST/$BASENAME.rpm"
  echo "wrote $DIST/$BASENAME.rpm"
fi

# ---- .pkg.tar.zst (Arch Linux) ------------------------------------------------------------------
if has archlinux; then
  command -v nfpm >/dev/null || { echo "error: nfpm not found (https://nfpm.goreleaser.com/install/)" >&2; exit 1; }
  # nfpm expands env vars in fields like version and arch, not in contents[].src.
  sed -e "s|\${STAGE}|$STAGE|g" "$HERE/nfpm.yaml" >"$WORK/nfpm.yaml"
  (cd "$ROOT" && VERSION="$VERSION" NFPM_ARCH="$PKG_ARCH" \
    nfpm package -f "$WORK/nfpm.yaml" -p archlinux -t "$DIST/$BASENAME.pkg.tar.zst")
  echo "wrote $DIST/$BASENAME.pkg.tar.zst"
fi

# ---- AppImage -----------------------------------------------------------------------------------
if has appimage; then
  APPDIR="$WORK/RustyFiles.AppDir"
  mkdir -p "$APPDIR"
  cp -a "$STAGE/usr" "$APPDIR/usr"
  cat >"$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export PATH="$HERE/usr/bin:$PATH"
exec "$HERE/usr/bin/rustyfiles" "$@"
EOF
  chmod 755 "$APPDIR/AppRun"
  install -Dm644 "$HERE/$APP_ID.desktop" "$APPDIR/$APP_ID.desktop"
  install -Dm644 "$ROOT/crates/rf-app/assets/rustyfiles.png" "$APPDIR/rustyfiles.png"
  cp "$APPDIR/rustyfiles.png" "$APPDIR/.DirIcon"
  install -Dm644 "$ROOT/crates/rf-app/assets/rustyfiles.png" "$APPDIR/$APP_ID.png"

  # Digests from the official GitHub release asset metadata:
  # https://github.com/AppImage/appimagetool/releases/tag/1.9.1
  # https://github.com/AppImage/type2-runtime/releases/tag/20251108
  TOOL_VERSION=1.9.1
  RUNTIME_VERSION=20251108
  case "$ARCH" in
    x86_64)
      TOOL_SHA256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
      RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
      ;;
    aarch64)
      TOOL_SHA256=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158
      RUNTIME_SHA256=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
      ;;
  esac
  download_verified() {
    local url="$1" file="$2" sha="$3" mode="${4:-}"
    if [[ ! -f "$file" ]] || ! echo "$sha  $file" | sha256sum -c --status; then
      local tmp="${file}.part.$$"
      curl -fsSL --retry 3 -o "$tmp" "$url"
      echo "$sha  $tmp" | sha256sum -c -
      mv -f "$tmp" "$file"
    fi
    [[ -n "$mode" ]] && chmod "$mode" "$file"
    return 0
  }
  mkdir -p "$CARGO_TARGET_DIR"
  TOOL="${APPIMAGETOOL:-$CARGO_TARGET_DIR/appimagetool-$TOOL_VERSION-$ARCH.AppImage}"
  if [[ -n "${APPIMAGETOOL:-}" ]]; then
    echo "$TOOL_SHA256  $TOOL" | sha256sum -c -
  else
    download_verified \
      "https://github.com/AppImage/appimagetool/releases/download/$TOOL_VERSION/appimagetool-$ARCH.AppImage" \
      "$TOOL" "$TOOL_SHA256" +x
  fi
  RUNTIME="$CARGO_TARGET_DIR/type2-runtime-$RUNTIME_VERSION-$ARCH"
  download_verified \
    "https://github.com/AppImage/type2-runtime/releases/download/$RUNTIME_VERSION/runtime-$ARCH" \
    "$RUNTIME" "$RUNTIME_SHA256" +x

  OUT="$DIST/$BASENAME.AppImage"
  APPDIR="$(cd "$APPDIR" && pwd)"
  TOOL="$(cd "$(dirname "$TOOL")" && pwd)/$(basename "$TOOL")"
  RUNTIME="$(cd "$(dirname "$RUNTIME")" && pwd)/$(basename "$RUNTIME")"
  REPO="${GITHUB_REPOSITORY:-Pyrex01/rustyfiles}"
  UPDATE_INFO="gh-releases-zsync|${REPO%%/*}|${REPO#*/}|latest|rustyfiles-*-linux-$ARCH.AppImage.zsync"
  rm -f "$OUT.zsync"
  (cd "$DIST" && ARCH="$ARCH" APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" --no-appstream \
    --runtime-file "$RUNTIME" -u "$UPDATE_INFO" "$APPDIR" "$OUT")
  echo "wrote $OUT"
  if [[ -s "$OUT.zsync" ]]; then
    echo "wrote $OUT.zsync"
  else
    warn "zsyncmake not found, so $OUT.zsync was not written; AppImage delta updates need it"
  fi
fi

echo "==> done"
ls -lh "$DIST"
