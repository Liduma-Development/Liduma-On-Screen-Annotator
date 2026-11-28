<p align="center">
  <img src="assets/losa-logo.png" alt="Losa Logo" width="128" />
</p>

# Losa — Liduma On Screen Annotator

**Losa** is a fast, lightweight, Linux-first on-screen annotator written in **Rust**. It lets you draw directly over your desktop using a native Wayland layer-shell overlay, features a **macOS-style dot draw pointer** that tracks your cursor hotspot, automatically adopts your **system theme accent color** (or a custom accent), and includes a **TUI** (`ratatui`) for remote control, live desktop preview, and terminal scratchpad drawing.

> **Note:** This project is **vibecoded** with AI assistance.

---

## Features

- **Native Wayland Overlay (`zwlr_layer_shell_v1`)** — Transparent, always-on-top overlay with anti-aliased `tiny-skia` rendering (works on KDE Plasma, Hyprland, Sway, River, Niri, etc.).
- **macOS-Style Dot Pointer** — Replaces the standard arrow in Draw mode with a crisp, brush-sized colored dot + contrasting ring centered on the cursor hotspot.
- **System Theme Integration** — Automatically reads your KDE Plasma `AccentColor` and `ColorScheme` from `~/.config/kdeglobals` (with `LOSA_ACCENT=#RRGGBB` override and orange `#E9643A` fallback).
- **Click-Through (Passthrough) Mode** — Toggle between **DRAW** and **PASS** (`Tab` / `Esc` / HUD pill / `losa toggle`). In passthrough mode, clicks pass through to your desktop windows while keeping the floating HUD pill clickable.
- **7 Drawing Tools**:
  - `1` **Pen** (smooth Bezier freehand)
  - `2` **Highlighter** (semi-transparent wide marker)
  - `3` **Arrow** (straight line with arrowhead)
  - `4` **Line**
  - `5` **Rect**
  - `6` **Circle**
  - `7` **Eraser** (**Instant whole-shape erase** by default — touching any stroke, arrow, rect, or circle deletes the whole shape; switchable to classic **Pixel** brush eraser in the `⚙` HUD Settings or TUI `e`)
- **Interactive TUI (`losa tui`)**:
  - Connects to the running desktop overlay over a Unix socket (`$XDG_RUNTIME_DIR/losa.sock`).
  - Displays a live preview of your desktop annotations, tool/palette controls, and can launch/stop the overlay.
  - Includes a **TUI Scratchpad** tab (`Tab`) for drawing directly inside the terminal with mouse drag.
- **System Tray Icon (`StatusNotifierItem`)** — Appears in your KDE/Linux system tray with the Losa logo; left-click toggles Draw/Passthrough, and right-click provides quick access to tools, Undo/Clear, Eraser/Theme settings, TUI, and Quit.
- **CLI & Global Shortcut Support** — `losa toggle`, `losa undo`, `losa redo`, `losa clear`, `losa status`, `losa quit`.

---

## Installation

### Prerequisites

- **Rust** toolchain (`cargo`, `rustc`)
- A **Wayland** compositor supporting `zwlr_layer_shell_v1` (e.g., KDE Plasma Wayland, Hyprland, Sway)

### One-Line Install (Clones & Builds Automatically)

```bash
curl -fsSL https://raw.githubusercontent.com/Liduma-Development/Liduma-On-Screen-Annotator/main/install.sh | bash
```

### Pre-built Packages (`.deb`, `.rpm`, `.tar.gz`)

Download the latest pre-release package from [GitHub Releases](https://github.com/Liduma-Development/Liduma-On-Screen-Annotator/releases):

- **Debian / Ubuntu**: `sudo dpkg -i losa_*_amd64.deb`
- **Fedora / RHEL / openSUSE**: `sudo rpm -i losa-*.x86_64.rpm`
- **Generic Linux (`.tar.gz`)**: Extract and copy `losa` to `~/.local/bin/` or `/usr/local/bin/`

### Quick Install from Cloned Repo

`install.sh` automatically detects your distro (`apt`, `dnf`, `pacman`, `zypper`, `apk`, `xbps`, `emerge`), installs system dependencies + Rust if needed, builds the release binary, and installs `losa` to `~/.local/bin/losa`:

```bash
git clone https://github.com/Liduma-Development/Liduma-On-Screen-Annotator.git
cd Liduma-On-Screen-Annotator
chmod +x install.sh
./install.sh
```

To install system-wide into `/usr/local/bin/losa`:

```bash
./install.sh --system
```

### Build manually from source

```bash
cargo build --release
install -Dm755 ./target/release/losa ~/.local/bin/losa
```

---

## Usage

### Launch Desktop Overlay

```bash
losa             # Auto-detect Wayland or X11
losa --x11       # Force X11 backend
losa --wayland   # Force Wayland backend
losa --dark      # Force Dark UI theme
losa --light     # Force Light UI theme
```

### Launch TUI Controller & Scratchpad

```bash
losa tui
```

### CLI Remote Commands (great for KDE Global Shortcuts)

```bash
losa toggle   # Toggle between Draw and Click-Through (Passthrough) mode
losa undo     # Undo last stroke
losa redo     # Redo last undone stroke
losa clear    # Clear canvas
losa status   # Show current overlay state
losa quit     # Close running overlay
```

### Custom Accent Color Override

Losa automatically reads `AccentColor` from `~/.config/kdeglobals`. To override it manually:

```bash
LOSA_ACCENT="#E9643A" losa
```

---

## Keyboard Shortcuts

### Desktop Overlay

| Key | Action |
| --- | --- |
| `Tab` / `Esc` | Toggle Draw / Passthrough mode |
| `1` – `7` | Select tool (Pen, Highlight, Arrow, Line, Rect, Circle, Eraser) |
| `[` / `]` or Scroll | Decrease / Increase stroke width |
| `Ctrl+Z` / `u` / Right-Click | Undo |
| `Ctrl+Y` / `r` | Redo |
| `c` / `Delete` | Clear canvas |
| `q` | Quit overlay |

### TUI (`losa tui`)

| Key | Action |
| --- | --- |
| `Space` | Toggle Draw / Passthrough mode |
| `Tab` | Switch between Desktop Overlay & TUI Scratchpad |
| `1` – `7` | Select tool |
| `F1` – `F8` | Select palette color |
| `[` / `]` | Decrease / Increase stroke width |
| `u` / `r` / `c` | Undo / Redo / Clear |
| `s` / `x` | Start / Stop desktop overlay |
| `q` | Quit TUI |

---

## License

GPL-3.0
