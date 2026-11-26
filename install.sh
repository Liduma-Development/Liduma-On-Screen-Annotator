#!/usr/bin/env bash
set -euo pipefail

# Losa (Liduma On Screen Annotator) — Universal Linux Installer
# Supports Debian/Ubuntu, Fedora/RHEL, Arch/Manjaro, openSUSE, Alpine, Void, Gentoo.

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
  echo "[1/4] Detecting package manager and installing system dependencies..."

  if command -v apt-get >/dev/null 2>&1; then
    $SUDO apt-get update
    $SUDO apt-get install -y --no-install-recommends \
      build-essential pkg-config curl ca-certificates \
      libxkbcommon-dev libwayland-dev libx11-dev
  elif command -v dnf >/dev/null 2>&1; then
    $SUDO dnf install -y \
      gcc pkgconf-pkg-config curl ca-certificates \
      libxkbcommon-devel wayland-devel libX11-devel
  elif command -v yum >/dev/null 2>&1; then
    $SUDO yum install -y \
      gcc pkgconfig curl ca-certificates \
      libxkbcommon-devel wayland-devel libX11-devel
  elif command -v pacman >/dev/null 2>&1; then
    $SUDO pacman -Sy --needed --noconfirm \
      base-devel pkgconf curl ca-certificates \
      libxkbcommon wayland libx11
  elif command -v zypper >/dev/null 2>&1; then
    $SUDO zypper --non-interactive install \
      gcc pkg-config curl ca-certificates \
      libxkbcommon-devel wayland-devel libX11-devel
  elif command -v apk >/dev/null 2>&1; then
    $SUDO apk add --no-cache \
      build-base pkgconf curl ca-certificates \
      libxkbcommon-dev wayland-dev libx11-dev
  elif command -v xbps-install >/dev/null 2>&1; then
    $SUDO xbps-install -Sy \
      base-devel pkg-config curl ca-certificates \
      libxkbcommon-devel wayland-devel libX11-devel
  elif command -v emerge >/dev/null 2>&1; then
    $SUDO emerge --noreplace \
      virtual/pkgconfig net-misc/curl x11-libs/libxkbcommon dev-libs/wayland x11-libs/libX11
  else
    echo "Warning: Could not detect a supported package manager."
    echo "Please ensure gcc, pkg-config, curl, and libxkbcommon-dev are installed."
  fi
}

ensure_rust() {
  echo "[2/4] Checking Rust toolchain..."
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

build_losa() {
  echo "[3/4] Building Losa (release, single stripped binary)..."
  SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
  cd "$SCRIPT_DIR"
  cargo build --release
}

install_binary() {
  echo "[4/4] Installing losa binary..."
  BIN_SRC="./target/release/losa"

  if [ "$SYSTEM_INSTALL" = true ]; then
    $SUDO install -Dm755 "$BIN_SRC" /usr/local/bin/losa
    INSTALLED_PATH="/usr/local/bin/losa"
  else
    mkdir -p "$HOME/.local/bin"
    install -Dm755 "$BIN_SRC" "$HOME/.local/bin/losa"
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

  echo ""
  echo "Losa installed successfully at: $INSTALLED_PATH"
  echo "Run 'losa' (overlay), 'losa --x11' (X11), or 'losa tui' (TUI)."
}

if [ "$SKIP_DEPS" = false ]; then
  install_system_deps
fi
ensure_rust
build_losa
install_binary
