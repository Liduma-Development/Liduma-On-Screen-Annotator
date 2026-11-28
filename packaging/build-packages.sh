#!/usr/bin/env bash
set -euo pipefail

VERSION="${1:-0.1.0}"
RPM_VERSION="${VERSION//-/.}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="$ROOT_DIR/dist"

TAR_ARCH="${TAR_ARCH:-$(uname -m)}"
CARGO_TARGET="${CARGO_TARGET:-}"
CLEAN_DIST="${CLEAN_DIST:-1}"

if [ -z "${DEB_ARCH:-}" ]; then
  case "$TAR_ARCH" in
    x86_64) DEB_ARCH="amd64" ;;
    aarch64|arm64) DEB_ARCH="arm64" ;;
    i686|i386) DEB_ARCH="i386" ;;
    armv7l|armv7hl|armhf) DEB_ARCH="armhf" ;;
    *) DEB_ARCH="$TAR_ARCH" ;;
  esac
fi

if [ -z "${RPM_ARCH:-}" ]; then
  case "$TAR_ARCH" in
    x86_64) RPM_ARCH="x86_64" ;;
    aarch64|arm64) RPM_ARCH="aarch64" ;;
    i686|i386) RPM_ARCH="i686" ;;
    armv7l|armv7hl|armhf) RPM_ARCH="armv7hl" ;;
    *) RPM_ARCH="$TAR_ARCH" ;;
  esac
fi

if [ -n "$CARGO_TARGET" ]; then
  BIN_PATH="$ROOT_DIR/target/$CARGO_TARGET/release/losa"
else
  BIN_PATH="$ROOT_DIR/target/release/losa"
fi

if [ ! -f "$BIN_PATH" ]; then
  echo "Building release binary..."
  if [ -n "$CARGO_TARGET" ]; then
    (cd "$ROOT_DIR" && cargo build --release --target "$CARGO_TARGET")
  else
    (cd "$ROOT_DIR" && cargo build --release)
  fi
fi

if [ "$CLEAN_DIST" = "1" ]; then
  rm -rf "$DIST_DIR"
fi
mkdir -p "$DIST_DIR"

echo "==> Building .tar.gz (${TAR_ARCH})..."
TAR_STAGE="$DIST_DIR/losa-v${VERSION}-linux-${TAR_ARCH}"
rm -rf "$TAR_STAGE"
mkdir -p "$TAR_STAGE"
cp "$BIN_PATH" "$TAR_STAGE/losa"
cp "$ROOT_DIR/assets/losa.desktop" "$TAR_STAGE/losa.desktop"
cp "$ROOT_DIR/assets/losa-logo.png" "$TAR_STAGE/losa-logo.png"
cp "$ROOT_DIR/README.md" "$TAR_STAGE/README.md"
cp "$ROOT_DIR/install.sh" "$TAR_STAGE/install.sh"
tar -C "$DIST_DIR" -czf "$DIST_DIR/losa-v${VERSION}-linux-${TAR_ARCH}.tar.gz" "losa-v${VERSION}-linux-${TAR_ARCH}"
rm -rf "$TAR_STAGE"

echo "==> Building .deb (${DEB_ARCH})..."
DEB_STAGE="$DIST_DIR/deb-stage-${DEB_ARCH}"
rm -rf "$DEB_STAGE"
mkdir -p "$DEB_STAGE/DEBIAN" \
  "$DEB_STAGE/usr/bin" \
  "$DEB_STAGE/usr/share/applications" \
  "$DEB_STAGE/usr/share/icons/hicolor/512x512/apps"

install -Dm755 "$BIN_PATH" "$DEB_STAGE/usr/bin/losa"
install -Dm644 "$ROOT_DIR/assets/losa.desktop" "$DEB_STAGE/usr/share/applications/losa.desktop"
install -Dm644 "$ROOT_DIR/assets/losa-logo.png" "$DEB_STAGE/usr/share/icons/hicolor/512x512/apps/losa.png"

cat >"$DEB_STAGE/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database /usr/share/applications >/dev/null 2>&1 || true
fi
EOF
chmod 755 "$DEB_STAGE/DEBIAN/postinst"

cat >"$DEB_STAGE/DEBIAN/control" <<EOF
Package: losa
Version: ${VERSION}
Section: graphics
Priority: optional
Architecture: ${DEB_ARCH}
Depends: libxkbcommon0, libdbus-1-3
Maintainer: Liduma Development <dev@liduma.org>
Description: Losa (Liduma On Screen Annotator) — fast Linux on-screen annotator
 Fast Wayland and X11 desktop annotator with under-cursor dot pointer,
 system theme integration, instant whole-shape eraser, system tray, and TUI.
EOF

DEB_OUT="$DIST_DIR/losa_${VERSION}_${DEB_ARCH}.deb"
if command -v dpkg-deb >/dev/null 2>&1; then
  dpkg-deb --build --root-owner-group "$DEB_STAGE" "$DEB_OUT"
else
  # Pure ar+tar fallback when dpkg-deb is unavailable
  echo "2.0" > "$DIST_DIR/debian-binary"
  tar -C "$DEB_STAGE/DEBIAN" --numeric-owner --owner=0 --group=0 -czf "$DIST_DIR/control.tar.gz" .
  tar -C "$DEB_STAGE" --exclude=./DEBIAN --numeric-owner --owner=0 --group=0 -cJf "$DIST_DIR/data.tar.xz" .
  ar rcs "$DEB_OUT" "$DIST_DIR/debian-binary" "$DIST_DIR/control.tar.gz" "$DIST_DIR/data.tar.xz"
  rm -f "$DIST_DIR/debian-binary" "$DIST_DIR/control.tar.gz" "$DIST_DIR/data.tar.xz"
fi
rm -rf "$DEB_STAGE"

if command -v rpmbuild >/dev/null 2>&1; then
  echo "==> Building .rpm (${RPM_ARCH})..."
  RPM_TOP="$DIST_DIR/rpmbuild-${RPM_ARCH}"
  rm -rf "$RPM_TOP"
  mkdir -p "$RPM_TOP"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
  cp "$BIN_PATH" "$RPM_TOP/SOURCES/losa"
  cp "$ROOT_DIR/assets/losa.desktop" "$RPM_TOP/SOURCES/losa.desktop"
  cp "$ROOT_DIR/assets/losa-logo.png" "$RPM_TOP/SOURCES/losa-logo.png"
  cp "$ROOT_DIR/packaging/losa.spec" "$RPM_TOP/SPECS/losa.spec"
  rpmbuild --target "$RPM_ARCH" --define "_topdir $RPM_TOP" --define "_version $RPM_VERSION" -bb "$RPM_TOP/SPECS/losa.spec"
  find "$RPM_TOP/RPMS" -name "*.rpm" -exec cp {} "$DIST_DIR/losa-${VERSION}-1.${RPM_ARCH}.rpm" \;
  rm -rf "$RPM_TOP"
else
  echo "==> Skipping .rpm (rpmbuild not installed locally; GitHub Actions builds it automatically)."
fi

ls -lh "$DIST_DIR"
