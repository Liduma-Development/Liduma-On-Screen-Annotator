#!/usr/bin/env bash
set -euo pipefail

# Losa (Liduma On Screen Annotator) — Universal Linux Clone & Install Script
# Can be run standalone (clones the GitHub repo) or from inside the cloned repo.

REPO_URL="https://github.com/Liduma-Development/Liduma-On-Screen-Annotator.git"
SYSTEM_INSTALL=false
SKIP_DEPS=false

for arg in "$@"; do
  case "$arg" in
    --system) SYSTEM_INSTALL=true ;;
    --no-deps) SKIP_DEPS=true ;;
    -h|--help)
      cat <<'EOF'
Losa Universal Installer

Usage: ./install.sh [OPTIONS]
   or: curl -fsSL https://raw.githubusercontent.com/Liduma-Development/Liduma-On-Screen-Annotator/main/install.sh | bash

Options:
  --system    Install binary to /usr/local/bin/losa (requires sudo) instead of ~/.local/bin/losa
  --no-deps   Skip system package manager dependency installation
  -h, --help  Show this help message
EOF
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 1
      ;;
  esac
done

SUDO=""
if [ "$(id -u)" -ne 0 ]; then
  if command -v sudo >/dev/null 2>&1; then
    SUDO="sudo"
  elif command -v doas >/dev/null 2>&1; then
    SUDO="doas"
  fi
fi

install_system_deps() {
  echo "[1/5] Detecting package manager and installing system dependencies..."

  if command -v apt-get >/dev/null 2>&1; then
    $SUDO apt-get update
    $SUDO apt-get install -y --no-install-recommends \
      git build-essential pkg-config curl ca-certificates \
      libxkbcommon-dev libwayland-dev libx11-dev libdbus-1-dev
  elif command -v dnf >/dev/null 2>&1; then
    $SUDO dnf install -y \
      git gcc pkgconf-pkg-config curl ca-certificates \
      libxkbcommon-devel wayland-devel libX11-devel dbus-devel
  elif command -v yum >/dev/null 2>&1; then
    $SUDO yum install -y \
      git gcc pkgconfig curl ca-certificates \
      libxkbcommon-devel wayland-devel libX11-devel dbus-devel
  elif command -v pacman >/dev/null 2>&1; then
    $SUDO pacman -Sy --needed --noconfirm \
      git base-devel pkgconf curl ca-certificates \
      libxkbcommon wayland libx11 dbus
  elif command -v zypper >/dev/null 2>&1; then
    $SUDO zypper --non-interactive install \
      git gcc pkg-config curl ca-certificates \
      libxkbcommon-devel wayland-devel libX11-devel dbus-1-devel
  elif command -v apk >/dev/null 2>&1; then
    $SUDO apk add --no-cache \
      git build-base pkgconf curl ca-certificates \
      libxkbcommon-dev wayland-dev libx11-dev dbus-dev
  elif command -v xbps-install >/dev/null 2>&1; then
    $SUDO xbps-install -Sy \
      git base-devel pkg-config curl ca-certificates \
      libxkbcommon-devel wayland-devel libX11-devel dbus-devel
  elif command -v emerge >/dev/null 2>&1; then
    $SUDO emerge --noreplace \
      dev-vcs/git virtual/pkgconfig net-misc/curl x11-libs/libxkbcommon dev-libs/wayland x11-libs/libX11 sys-apps/dbus
  else
    echo "Warning: Could not detect a supported package manager."
    echo "Please ensure git, gcc, pkg-config, curl, libxkbcommon-dev, and dbus-dev are installed."
  fi
}

ensure_rust() {
  echo "[2/5] Checking Rust toolchain..."
  if [ -f "$HOME/.cargo/env" ]; then
    # shellcheck source=/dev/null
    . "$HOME/.cargo/env"
  fi

  if ! command -v cargo >/dev/null 2>&1 || ! command -v rustc >/dev/null 2>&1; then
    echo "Rust not found. Installing via rustup..."
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
    # shellcheck source=/dev/null
    . "$HOME/.cargo/env"
  fi
  echo "Using $(rustc --version)"
}

prepare_repo() {
  echo "[3/5] Preparing repository..."
  SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" 2>/dev/null && pwd || pwd)"
  if [ -f "$SCRIPT_DIR/Cargo.toml" ] && grep -q 'name = "losa"' "$SCRIPT_DIR/Cargo.toml"; then
    WORK_DIR="$SCRIPT_DIR"
    TEMP_CLONE=""
  else
    TEMP_CLONE="$(mktemp -d -t losa-src-XXXXXX)"
    trap 'rm -rf "$TEMP_CLONE"' EXIT
    echo "Cloning $REPO_URL..."
    git clone --depth 1 "$REPO_URL" "$TEMP_CLONE"
    WORK_DIR="$TEMP_CLONE"
  fi
  cd "$WORK_DIR"
}

build_losa() {
  echo "[4/5] Building Losa (release, single stripped binary)..."
  cargo build --release
}

install_binary() {
  echo "[5/5] Installing losa binary, desktop entry, and icons..."
  BIN_SRC="./target/release/losa"

  if [ "$SYSTEM_INSTALL" = true ]; then
    $SUDO install -Dm755 "$BIN_SRC" /usr/local/bin/losa
    $SUDO install -Dm644 ./assets/losa.desktop /usr/local/share/applications/losa.desktop
    $SUDO sed -i 's|^Exec=.*|Exec=/usr/local/bin/losa|' /usr/local/share/applications/losa.desktop
    $SUDO install -Dm644 ./assets/losa-logo.png /usr/local/share/icons/hicolor/512x512/apps/losa.png
    $SUDO rm -f /usr/local/share/icons/hicolor/scalable/apps/losa.svg
    if command -v update-desktop-database >/dev/null 2>&1; then
      $SUDO update-desktop-database /usr/local/share/applications >/dev/null 2>&1 || true
    fi
    INSTALLED_PATH="/usr/local/bin/losa"
  else
    mkdir -p "$HOME/.local/bin"
    install -Dm755 "$BIN_SRC" "$HOME/.local/bin/losa"
    install -Dm644 ./assets/losa.desktop "$HOME/.local/share/applications/losa.desktop"
    sed -i "s|^Exec=.*|Exec=$HOME/.local/bin/losa|" "$HOME/.local/share/applications/losa.desktop"
    install -Dm644 ./assets/losa-logo.png "$HOME/.local/share/icons/hicolor/512x512/apps/losa.png"
    rm -f "$HOME/.local/share/icons/hicolor/scalable/apps/losa.svg"
    if command -v update-desktop-database >/dev/null 2>&1; then
      update-desktop-database "$HOME/.local/share/applications" >/dev/null 2>&1 || true
    fi
    INSTALLED_PATH="$HOME/.local/bin/losa"

    case ":$PATH:" in
      *":$HOME/.local/bin:"*) ;;
      *)
        echo ""
        echo "Note: $HOME/.local/bin is not in your current PATH."
        echo "Add this line to your ~/.bashrc or ~/.zshrc:"
        echo "  export PATH=\"\$HOME/.local/bin:\$PATH\""
        ;;
    esac
  fi

  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$HOME/.local/share/icons/hicolor" >/dev/null 2>&1 || true
  fi
  rm -f "$HOME/.cache/icon-cache.kcache"
  if command -v kbuildsycoca6 >/dev/null 2>&1; then
    kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
  fi

  echo ""
  echo "Losa installed successfully at: $INSTALLED_PATH"
  echo "Run 'losa' (overlay), 'losa --x11' (X11), or 'losa tui' (TUI)."
}

if [ "$SKIP_DEPS" = false ]; then
  install_system_deps
fi
ensure_rust
prepare_repo
build_losa
install_binary
