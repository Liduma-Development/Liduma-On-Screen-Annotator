<p align="center">
  <img src="assets/losa-logo.png" alt="Losa Logo" width="128" />
</p>

# Losa — Liduma On Screen Annotator

**Losa** is a fast, lightweight, Linux-first on-screen annotator written in **Rust**. It lets you draw directly over your desktop on **Wayland** (`zwlr_layer_shell_v1`) and **X11** (`--x11`), features a **hardware-composited macOS-style dot pointer** over your real system cursor, integrates with your **system theme** (Dark/Light + accent color, or custom accent), and gives you a floating HUD with a **Photoshop-style color picker** and **fully customizable shortcuts**.

> **Note:** This project is **vibecoded** with AI assistance.

---

## Screenshots

<p align="center">
  <img src="assets/screenshots/hud-draw-dark.png" alt="Losa Floating HUD &amp; On-Screen Annotations" width="820" />
</p>

<p align="center">
  <img src="assets/screenshots/settings-dark.png" alt="Losa Settings Panel (Dark Theme)" width="420" />
  <img src="assets/screenshots/settings-light.png" alt="Losa Settings Panel (Light Theme &amp; Custom Accent)" width="420" />
</p>

---

## Features

- **Wayland & X11 Support** — Native `zwlr_layer_shell_v1` overlay on Wayland (Niri, KDE Plasma, Hyprland, Sway, River, etc.) plus a 32-bit ARGB `--x11` fallback.
- **Zero-Hover-CPU Dot Cursor** — Composites your real system cursor over a brush-sized colored dot on the hardware cursor plane for smooth performance even on low-end hardware.
- **Digital Pen / Tablet Support** — Native `zwp_tablet_v2` pen motion, tip click, and barrel button undo on Wayland.
- **Click-Through (Passthrough) Mode** — Toggle between **DRAW** and **PASS** via shortcut (`Tab` / `Esc` by default), HUD pill, system tray, or `losa toggle`. Committed drawings hide cleanly in Passthrough mode and return in the exact same positions when Draw mode is re-enabled. On **Niri**, function-key and modifier toggle shortcuts (`F1`, `Ctrl+Shift+A`, etc.) sync automatically so they work even from Passthrough mode.
- **7 Drawing Tools** *(all shortcuts customizable in Settings)*:
  - `1` **Pen** — smooth Bezier freehand
  - `2` **Highlighter** — semi-transparent wide marker
  - `3` **Arrow** — straight line with arrowhead
  - `4` **Line**
  - `5` **Rectangle**
  - `6` **Circle / Ellipse**
  - `7` **Eraser** — **Instant whole-shape erase** by default (touching any stroke or shape deletes it cleanly with Undo support), or classic **Pixel** eraser in Settings
- **Photoshop-Style Color Picker & Custom App Accent** — 1:1 Saturation/Value square + Hue bar, 12 quick presets, explicit **SAVE COLOR** per palette slot, `x` shortcut to swap between your 1st and 2nd colors, and customizable **App Color** (`SYSTEM`, quick presets, or **SET FROM PICKER**).
- **Layout-Independent Global Shortcuts** — Shortcuts match physical keys regardless of active keyboard layout (e.g. pressing `A` on a Persian layout still triggers `a`). Supports `Ctrl`, `Alt`, `Shift`, and `Super` combinations.
- **System Tray Icon (`StatusNotifierItem`)** — Left-click toggles Draw/Passthrough; right-click gives quick access to tools, Undo/Redo/Clear, Settings, and Quit.
- **CLI Control** — `losa toggle`, `losa undo`, `losa redo`, `losa clear`, `losa status`, `losa quit`.

---

## Installation

### Pre-built Packages (`.deb`, `.rpm`, `.tar.gz`)

Download the package for your architecture (`amd64`/`x86_64`, `i386`/`i686`, `arm64`/`aarch64`, `armhf`/`armv7hl`) from [GitHub Releases](https://github.com/Liduma-Development/Liduma-On-Screen-Annotator/releases):

- **Debian / Ubuntu**: `sudo dpkg -i losa_*_amd64.deb`
- **Fedora / RHEL / openSUSE**: `sudo rpm -i losa-*.x86_64.rpm`
- **Generic Linux (`.tar.gz`)**: Extract and run `./install.sh` (or copy `losa` to `~/.local/bin/`)

### One-Line Install (Builds from Source Automatically)

```bash
curl -fsSL https://raw.githubusercontent.com/Liduma-Development/Liduma-On-Screen-Annotator/main/install.sh | bash
```

### Quick Install from Cloned Repo

`install.sh` detects your distro (`apt`, `dnf`, `pacman`, `zypper`, `apk`, `xbps`, `emerge`), installs dependencies + Rust if needed, builds the single stripped release binary, and installs `losa` to `~/.local/bin/losa` (pass `--system` for `/usr/local/bin/losa`):

```bash
git clone https://github.com/Liduma-Development/Liduma-On-Screen-Annotator.git
cd Liduma-On-Screen-Annotator
chmod +x install.sh
./install.sh
```

---

## Usage

```bash
losa              # Auto-detect Wayland or X11
losa --wayland    # Force Wayland overlay
losa --x11        # Force X11 overlay
losa --dark       # Force Dark HUD theme
losa --light      # Force Light HUD theme
losa toggle       # Toggle Draw / Passthrough on running instance
losa undo         # Undo last stroke
losa redo         # Redo last undone stroke
losa clear        # Clear all drawings
losa status       # Print overlay state
losa quit         # Quit running overlay
```

Override the accent color via environment variable:

```bash
LOSA_ACCENT="#3B82F6" losa
```

---

## Default Keyboard Shortcuts

All shortcuts can be rebound directly inside **Settings (`s`)** (including while Passthrough mode is active):

| Default Key | Action |
| --- | --- |
| `Tab` / `Esc` | Toggle Draw / Passthrough mode |
| `1` – `7` | Select tool (Pen, Highlighter, Arrow, Line, Rect, Circle, Eraser) |
| `x` | Swap between 1st and 2nd palette colors |
| `d` | Toggle cursor dot indicator |
| `h` | Show / Hide floating HUD pill |
| `s` | Open / Close Settings |
| `u` / `Ctrl+Z` / Right-Click | Undo |
| `r` / `Ctrl+Y` | Redo |
| `c` / `Delete` | Clear canvas |
| `[` / `]` or Scroll | Decrease / Increase brush width |
| `q` | Quit overlay |

---

## License

This project is licensed under the **GNU General Public License v3.0 (GPL-3.0)** — see the [LICENSE](LICENSE) file for the full text.

> **License Preview (GPL-3.0):**
> You are free to **use**, **study**, **share**, and **modify** this software for any purpose.
> If you distribute modified versions or binaries, you must **disclose the source code** under the **same GPL-3.0 license**, preserve copyright/license notices, and state any changes made. Provided **as-is, without warranty**.
