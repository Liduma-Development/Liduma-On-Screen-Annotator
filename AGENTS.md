# Losa — Liduma On Screen Annotator (`AGENTS.md`)

## Project Overview

**Losa** (**L**iduma **O**n **S**creen **A**nnotator) is a fast, Linux-first on-screen annotator written in Rust.
It provides:
1. A native Wayland `zwlr_layer_shell_v1` transparent overlay (`src/overlay.rs`) with anti-aliased `tiny-skia` drawing (`src/canvas.rs`), a **macOS-style dot draw pointer** (`render_dot_cursor` + `wl_pointer.set_cursor`), a clickable floating HUD pill, and Click-Through (Passthrough) mode via `wl_surface.set_input_region`.
2. System theme integration (`src/theme.rs`) that reads KDE Plasma's `AccentColor` and `ColorScheme` from `~/.config/kdeglobals` (defaulting to orange `#E9643A`, with `LOSA_ACCENT` env override).
3. A `ratatui` TUI (`src/tui.rs`) with two views: a live Desktop Overlay controller/preview over Unix socket IPC (`$XDG_RUNTIME_DIR/losa.sock`, `src/ipc.rs`) and an interactive TUI Scratchpad.
4. CLI subcommands (`src/main.rs`): `losa`, `losa tui`, `losa toggle`, `losa undo`, `losa redo`, `losa clear`, `losa status`, `losa quit`.

## Changelog

### 2026-12-01 — HTML UI Mockups & README Screenshots
- Created faithful HTML/CSS/SVG mockups of Losa's UI in `assets/ui/`:
  - `assets/ui/hud-overlay.html` — Floating HUD pill in `DRAW` mode, hover tooltip (`Pen (1)`), on-screen annotations (Bezier pen, highlighter, arrow, rectangle, circle), and hardware-composited dot cursor.
  - `assets/ui/settings-dark.html` — Full Settings panel in Dark theme (`#E9643A` accent) with general toggles, App Color row, Photoshop-style SV + Hue color picker, 12 palette presets, and 4x4 customizable shortcuts grid.
  - `assets/ui/settings-light.html` — Full Settings panel in Light theme with custom `#3B82F6` blue accent.
- Captured PNG screenshots from the HTML files via headless Firefox into `assets/screenshots/` (`hud-draw-dark.png`, `settings-dark.png`, `settings-light.png`).
- Added `assets/ui/article-cover.html` and captured text-free, safe-zone-centered `assets/screenshots/losa-cover.png` (1200x675) for the Najvaei.ir blog article (vitrin, post cards, and mobile UI).
- Embedded the screenshots in a new `## Screenshots` section in `README.md`.

### 2026-11-28 — Updated Logo & System Tray Icon (`Glossy Screen Annotation Icon.png`)
- Replaced `assets/losa-logo.png` with `/home/nima/Downloads/Glossy Screen Annotation Icon.png` (1254x1254 RGBA), updating the README logo, desktop launcher icon, and embedded `StatusNotifierItem` system tray icon (`src/tray.rs`).

### 2026-11-28 — Removed `SAVE COLOR` Button & Added Button Hover/Click Effects
- Removed the redundant `SAVE COLOR` button (`HudAction::SavePickedColor`) from Settings since picking a color in the Photoshop-style picker already persists immediately.
- Added visual hover and click/press effects (`hover_btn_idx`, `pressed_btn_idx`, `pointer_down` in `draw_hud_into`, `src/overlay.rs` & `src/x11_overlay.rs`) across all HUD and Settings buttons and circular color swatches.
- Added a `RESET` button for shortcuts (`HudAction::ResetShortcuts` in `src/overlay.rs` & `src/x11_overlay.rs`) in Settings to restore all 16 shortcuts to their defaults (and re-sync Niri global bind).

### 2026-11-28 — `v0.1.1`: Removed TUI, Fully Customizable Tool Shortcuts (1–7), & Updated README
- Removed `src/tui.rs`, `ratatui`/`crossterm` dependencies from `Cargo.toml`, `losa tui` subcommand from `src/main.rs`, and `Open TUI Controller` from `src/tray.rs`.
- Made all 16 shortcuts customizable in `ShortcutConfig` (`src/config.rs`), `draw_hud_into` Settings 4x4 grid + `press_key` (`src/overlay.rs`), and `KeyPress` (`src/x11_overlay.rs`), including `tool_pen`..`tool_eraser` (`1`–`7`), `redo`, `swap_colors`, and `quit`, plus dynamic tool tooltips.
- Added binding and trigger support for mouse extra buttons (`mouse_button_to_name`, `MouseRight`, `MouseMiddle`, `MouseSide`, `MouseExtra`, `MouseBack`, `MouseForward`, plus `0x14b`–`0x14d` pointer fallback), digital pen barrel buttons (`tablet_button_to_name`, `PenLeft`, `PenBtn1`–`PenBtn3`, `PenRight`), and tablet pad buttons (`ZwpTabletPadV2` `PadBtn*`), plus any keyboard keycode fallback (`Key{raw_code}`), unified via `finish_rebind` and `apply_shortcut_name` (`src/overlay.rs` & `src/x11_overlay.rs`).
- Rewrote `README.md` with up-to-date features, multi-arch installation, customizable shortcuts table, vibecoded note, and a GPL-3.0 license preview.

### 2026-11-28 — `v0.1.1`: Explicit `SAVE COLOR` Button & `Swap 1/2` Color Shortcut (`x`)
- Added an explicit `SAVE COLOR` button (`HudAction::SavePickedColor` in `src/overlay.rs` and `src/x11_overlay.rs`) next to the Photoshop color picker's hex preview to persist the picked color to the active palette slot (`~/.config/losa/config.json`).
- Added `swap_colors` shortcut (default `x`, `ShortcutAction::SwapColors` in `src/config.rs`, `src/overlay.rs`, and `src/x11_overlay.rs`) to toggle between the 1st and 2nd palette colors, and exposed it in Settings as `Swap 1/2`.
- Bumped package version to `0.1.1` in `Cargo.toml` for release `v0.1.1`.

### 2026-11-28 — Switched License to GPL-3.0
- Replaced `LICENSE` with the GNU General Public License v3.0 (`GPL-3.0-only`) and updated `Cargo.toml`, `packaging/losa.spec`, and `README.md`.

### 2026-11-28 — Layout-Independent Shortcuts, Passthrough Rebind Focus, Photoshop Color Picker, App Accent Customization, & Bold Hotkeys
- Added physical evdev keycode mapping (`raw_code_to_name`, `format_shortcut_event`, `is_modifier_key` in `src/overlay.rs`) so shortcuts always match physical keys regardless of active keyboard layout (e.g., Persian `ش` resolves to `a`).
- Fixed shortcut rebinding while Passthrough mode is active (`sync_keyboard_interactivity` in `src/overlay.rs` and `grab_keyboard` in `src/x11_overlay.rs`) so clicking a shortcut in Settings temporarily captures keyboard input until the new key is pressed or cancelled, and added a 120ms toggle debounce in `set_passthrough`.
- Added a Photoshop-style 1:1 Saturation/Value square + Hue bar color picker (`draw_sv_box`, `draw_hue_bar`, `hsv_to_rgba`, `rgba_to_hsv`, drag-to-pick in `src/overlay.rs`) in Settings.
- Added App Accent customization (`custom_accent` in `src/config.rs`, `Theme::apply_custom_accent` in `src/theme.rs`, `SYSTEM` / preset circles / `SET FROM PICKER` in `src/overlay.rs` & `src/x11_overlay.rs`).
- Formatted Settings hotkeys without `[ ]` brackets and with bold key labels (`draw_hud_text_bold`), added `LICENSE` (MIT), and noted that the project is vibecoded in `README.md`.

### 2026-11-28 — Niri Global Toggle Sync, Solid Eraser Dot Cursor, & HUD Button Hover Tooltips
- Added automatic Niri compositor keybind sync (`sync_niri_toggle_bind`, `clear_niri_toggle_bind`, `to_niri_kdl_shortcut` in `src/overlay.rs`) so when `toggle_passthrough` is bound to a function key (`F1`–`F12`) or modifier combination (`Ctrl+Shift+A`, `Super+...`), Losa registers a managed `spawn "<exe>" "toggle"` bind in `~/.config/niri/config.kdl` while running and cleans it up on exit — enabling toggling back from Passthrough mode to Draw mode.
- Updated `render_dot_cursor` and `render_pointer_indicator` (`src/canvas.rs`) to render the Eraser pointer as a solid dot (matching the drawing tools' dot style) instead of an outlined ring.
- Added hover tooltips (`tooltip_for_action` + tooltip pill in `draw_hud_into`, `src/overlay.rs` & `src/x11_overlay.rs`) showing button names and shortcuts when hovering over HUD buttons.

### 2026-11-28 — Multi-Arch Release Packages (`.deb`, `.rpm`, `.tar.gz`) & Full Modifier Shortcuts (`Ctrl+Shift+A`, `Super+`)
- Expanded `.github/workflows/release.yml`, `packaging/build-packages.sh`, and `packaging/losa.spec` to build `.tar.gz`, `.deb`, and `.rpm` packages across 4 Linux architectures: `x86_64`/`amd64`, `i686`/`i386` (32-bit x86), `aarch64`/`arm64`, and `armv7hl`/`armhf` (32-bit ARM), and upload all artifacts to the GitHub Release / Pre-release.
- Fixed `format_shortcut` (`src/overlay.rs`) and `x11_keycode_to_shortcut` (`src/x11_overlay.rs`) to preserve `Shift+` when combined with `Ctrl`, `Alt`, or `Super` (fixing shortcuts like `Ctrl+Shift+a`), added `Super+` (`mods.logo` / `Mod4Mask`) support, and restricted the `Escape` fallback in `press_key` (`src/overlay.rs`) to unmodified `Escape`.
- Added unit test `format_shortcut_preserves_shift_and_super_with_letters` in `src/overlay.rs`.

### 2026-11-28 — System Cursor Composition, Digital Pen (`zwp_tablet_v2`), Multi-Font, Deep System Theme, & Hide-on-Passthrough
- Updated `render_dot_cursor` (`src/canvas.rs`) to load the user's active system cursor theme via `xcursor` (`XCURSOR_THEME`, `gsettings`, `kdeglobals`, `~/.icons/default`) and composite it over the exact-diameter colored dot on the hardware cursor plane.
- Added native `zwp_tablet_manager_v2` / `zwp_tablet_tool_v2` support + `BTN_TOUCH` (`0x14a`) handling in `src/overlay.rs` so digital pens/tablets click, draw, erase, and undo natively.
- Expanded `load_hud_font` (`src/overlay.rs`) to discover `.ttf`, `.otf`, and `.ttc` fonts via `fc-match` and recursive `~/.local/share/fonts` + `/usr/share/fonts` scanning.
- Deepened `Theme::detect_with_mode` (`src/theme.rs`) to read `gsettings` `color-scheme`, GTK 3/4 `settings.ini`, KDE `kdeglobals`, and Noctalia palettes (`~/.config/noctalia/palettes/*.json`), and elevated Dark/Light Settings surface contrast.
- Updated `draw()` (`src/overlay.rs` & `src/x11_overlay.rs`) to hide committed drawings on screen while Passthrough mode is active and restore them in the exact same positions when Draw mode is re-enabled.

### 2026-11-28 — Hardware Cursor Plane Optimization (Zero Hover CPU / Niri Fix)
- Moved the arrow + under-tip colored dot (and eraser ring) onto the Wayland hardware cursor surface (`render_dot_cursor` in `src/canvas.rs` + `wl_pointer.set_cursor` in `src/overlay.rs`) so hovering/moving the mouse never triggers full-screen `wl_shm` redraws or 4.2 MB buffer copies on low-end CPUs/GPUs (Pentium G2020 / Radeon HD 5000 on Niri).
- Full-screen overlay now only redraws during actual strokes, eraser trails, or HUD interactions.

### 2026-11-27 — `Ctrl+Key` / Modifier Shortcut Rebinding & Wayland Keyboard Focus Fix
- Fixed `keysym_to_name` / `format_shortcut` (`src/overlay.rs`) to resolve raw XKB keysyms + `Ctrl+` / `Alt+` / `Shift+` modifiers (so `Ctrl+a`, `Ctrl+Shift+z`, `F1`–`F12`, etc. can be rebound and matched instead of being dropped as control characters).
- Ignored standalone modifier key presses (`Shift_L/R`, `Control_L/R`, `Alt_L/R`, `Super_L/R`) during shortcut rebinding.
- Tracked `keyboard_focused` in `KeyboardHandler::enter`/`leave` and re-asserted `KeyboardInteractivity::Exclusive` + `layer_surface.commit()` on pointer press when unfocused in Draw mode.

### 2026-11-27 — Updated Logo (`Modern Annotation Pen Icon.png`)
- Replaced `assets/losa-logo.png` with `/home/nima/Downloads/Modern Annotation Pen Icon.png` (512x512 RGBA) and removed the old `assets/losa-logo.svg` so KDE/desktop menus and the system tray always display the new PNG logo.

### 2026-11-27 — Desktop Launcher (`losa.desktop`) Fix for KDE System Menu & Packages
- Fixed `assets/losa.desktop` (`Exec=/usr/bin/losa`, `StartupNotify=false`, `Version=1.0`).
- Updated `install.sh` to rewrite `Exec=` to the exact installed path (`$HOME/.local/bin/losa` or `/usr/local/bin/losa`) and refresh `update-desktop-database` and `kbuildsycoca6`.
- Added `DEBIAN/postinst` (`packaging/build-packages.sh`) and `%post` / `%postun` (`packaging/losa.spec`) to refresh the desktop database on `.deb` and `.rpm` install.

### 2026-11-27 — X11 `grab_keyboard` & Wayland `configure` Exclusive Keyboard Fix
- Added X11 `grab_keyboard` / `ungrab_keyboard` (`GrabMode::ASYNC`) in `src/x11_overlay.rs` so Draw mode exclusively captures keyboard input on X11/XWayland as well as Wayland.
- Re-asserted `KeyboardInteractivity::Exclusive` during Wayland `LayerShellHandler::configure` (`src/overlay.rs`) when Draw mode is active.
- Verified `losa.desktop` is packaged in `.deb` (`/usr/share/applications/losa.desktop`) and `.rpm` (`%{_datadir}/applications/losa.desktop`).

### 2026-11-27 — Packaging (`.deb`, `.rpm`, `.tar.gz`), Standalone Clone `install.sh`, & GitHub Pre-release
- Added `packaging/losa.spec` and `packaging/build-packages.sh` to build `.tar.gz`, `.deb` (via `dpkg-deb` or `ar`+`tar` fallback), and `.rpm` (via `rpmbuild`) packages.
- Updated `install.sh` to automatically clone the GitHub repository into a temporary directory when run standalone (e.g., `curl ... | bash`), while still supporting in-repo execution.
- Added `.github/workflows/release.yml` to build `.tar.gz`, `.deb`, and `.rpm` and publish a GitHub Pre-release on `v*-*` tags (`v0.1.0-pre.1`).
- Added `/dist/` to `.gitignore` and documented pre-release packages and one-line install in `README.md`.

### 2026-11-27 — Exclusive Keyboard Grab, Rich Settings Panel, Customizable Colors/Shortcuts, Hide HUD, & New Logo
- Switched Wayland `LayerSurface` keyboard interactivity to `KeyboardInteractivity::Exclusive` in Draw mode (`src/overlay.rs`) so typed keys never leak into underlying terminals/editors while Losa shortcuts remain active; `KeyboardInteractivity::None` is restored in Passthrough mode.
- Expanded `LosaConfig` (`src/config.rs`) with `show_cursor_dot`, `hide_hud`, `custom_palette`, and `ShortcutConfig` (customizable keybindings).
- Upgraded the HUD Settings popover (`src/overlay.rs`) into a full Settings panel with General toggles (`ERASER: INSTANT/PIXEL`, `THEME: AUTO/DARK/LIGHT`, `DOT: ON/OFF`, `HUD: SHOW/HIDE`, `PX -/+`), a 12-preset Palette Slot Customizer + `RESET`, and an interactive Click-to-Rebind Shortcut editor.
- Added `Show / Hide HUD`, `Toggle Cursor Dot`, and `Open Settings` to the System Tray right-click menu (`src/tray.rs`) and `ToggleCursorDot`, `ToggleHud`, `SetSettingsOpen` to IPC (`src/ipc.rs`).
- Updated `assets/losa-logo.png` from `/home/nima/Downloads/Neon Gradient Annotation Pen Icon.png` (512x512 RGBA).

### 2026-11-27 — System Tray (StatusNotifierItem) & Desktop Entry
- Added `src/tray.rs` using `ksni` (StatusNotifierItem D-Bus protocol) with the embedded Losa logo, left-click Draw/Passthrough toggle, and right-click context menu (Tools, Undo/Redo/Clear, Eraser Mode & Theme Mode settings, Open TUI, Quit).
- Wired `tray::spawn_tray()` into both Wayland (`src/overlay.rs`) and X11 (`src/x11_overlay.rs`) overlays.
- Added `assets/losa.desktop` and updated `install.sh` to install the `.desktop` entry, icons, and `dbus` dev dependencies across distros.

### 2026-11-27 — Exact-Diameter Pointer Dot, Smooth Ribbon Eraser Trail, and Ghosting Fix
- Sized the under-cursor pointer dot (`render_pointer_indicator` in `src/canvas.rs`) to match the exact drawn line diameter (`brush_width * 0.5` radius, min `2.0px`) instead of an oversized `8.5px+` radius.
- Replaced segmented round-cap strokes in `render_eraser_trail` (`src/canvas.rs`) with a single filled tapered polygon using `LinearGradient`, eliminating overlapping circle artifacts inside the eraser tail.
- Fixed X11/Wayland dirty-patch clearing (`dirty_patch = union_rect(prev_active_rect, curr_active_rect)` in `src/x11_overlay.rs` and `src/overlay.rs`) so moving the pointer never leaves crescent ghosting artifacts.

### 2026-11-27 — Mouse/Terminal Input Fix, Light/Dark Theme Mode, and Transparent Logo
- Fixed Wayland overlay input/rendering stalls (`src/overlay.rs`): added a 40ms timeout guard on `frame_pending` so redraws never deadlock if a compositor frame callback is delayed, ensured `pointer_inside` is updated on `Motion` and `Press` (so mouse drawing works immediately even when launched over a terminal), and explicitly called `update_input_region` on `configure`.
- Added `ThemeMode` (`Auto`, `Dark`, `Light`) in `src/theme.rs`, persisted in `src/config.rs`, exposed via `--dark` / `--light` CLI flags (`src/main.rs`), `SetThemeMode`/`CycleThemeMode` IPC (`src/ipc.rs`), the HUD Settings popover (`THEME: AUTO/DARK/LIGHT`), and TUI (`t` keybind + Light/Dark terminal styling in `src/tui.rs`).
- Added a transparent, Light/Dark-compatible Losa logo (`assets/losa-logo.svg` and `assets/losa-logo.png`) and embedded it in `README.md`.

### 2026-11-26 — Under-Cursor Dot Indicator, Fading Eraser Trail, and TrueType HUD Font
- Kept the system mouse arrow cursor visible on top (`ThemedPointer` / `CursorIcon::Default` on Wayland, default root cursor on X11) and rendered the solid colored dot (or eraser ring) centered underneath the cursor tip (`render_pointer_indicator` in `src/canvas.rs`).
- Added a tapered, fading tail behind the moving eraser pointer (`render_eraser_trail` in `src/canvas.rs`) that automatically fades out within 180ms when stationary.
- Replaced the 3x5 bitmap HUD text with anti-aliased TrueType rendering via `fontdue` (`draw_hud_text` in `src/overlay.rs`, loading system Noto Sans / DejaVu Sans with `fc-match` and keeping the 3x5 font as fallback).
- Expanded `.gitignore` for logs, temp files, swap files, and editor directories.

### 2026-11-26 — Vector HUD Icons, Instant Whole-Shape Eraser, and Settings Popover
- Replaced text labels on HUD tool/action buttons (`src/overlay.rs`) with crisp `tiny-skia` vector icons for Pen, Highlighter, Arrow, Line, Rect, Circle, Eraser, Undo, Clear, Settings gear (`⚙`), and Quit (`×`).
- Added `EraserMode::Instant` (default) and `EraserMode::Pixel` in `src/canvas.rs` with `erase_at` hit-testing for freehand strokes, lines, arrows, rectangles, and circles/ellipses, plus full Undo/Redo support (`HistoryEntry`).
- Added `src/config.rs` (`~/.config/losa/config.json`) to persist `eraser_mode`, exposed via the HUD Settings popover (`⚙` -> `ERASER: INSTANT` / `ERASER: PIXEL` + `PX -/+`), IPC (`SetEraserMode`/`ToggleEraserMode` in `src/ipc.rs`), and TUI (`e` keybind + tool icons in `src/tui.rs`).
- Wired Instant Eraser in both `src/overlay.rs` (Wayland) and `src/x11_overlay.rs` (X11).

### 2026-11-26 — Universal Linux `install.sh`
- Added `install.sh` supporting Debian/Ubuntu (`apt-get`), Fedora/RHEL (`dnf`/`yum`), Arch/Manjaro (`pacman`), openSUSE (`zypper`), Alpine (`apk`), Void (`xbps-install`), and Gentoo (`emerge`), installing dependencies, Rust via `rustup` if missing, building `--release`, and installing `losa` to `~/.local/bin/losa` (or `/usr/local/bin/losa` with `--system`).
- Documented `install.sh` in `README.md`.

### 2026-11-26 — X11 Backend Option (`--x11` / `--backend x11`)
- Added `x11rb` (`render`, `shape`, `xfixes`) in `Cargo.toml` and implemented `src/x11_overlay.rs` (`run_x11_overlay`) with 32-bit ARGB transparent overlay, `XRender` macOS-style dot cursor, `XFixes` click-through passthrough input shape, patch-based drawing, and shared HUD + Unix socket IPC.
- Added `--backend <auto|wayland|x11>`, `--x11`, and `--wayland` CLI flags in `src/main.rs`.

### 2026-11-26 — Patch-Based Active Stroke Rendering (Low-End CPU Optimization)
- Pre-swizzled `committed_bgra` once per committed state change in `src/overlay.rs` and replaced full-screen per-frame `frame_rgba` swizzling with tiny bounding-box `patch_rgba` rasterization (`render_active_translated` in `src/canvas.rs`), cutting per-frame CPU pixel work by ~40–75x on 2-core CPUs.

### 2026-11-26 — Performance Optimization (Zero-Alloc Cached Layer + Vsync Pacing + Dirty Damage)
- Split `CanvasState::render` into `render_committed`, `render_active`, and `active_bounds` in `src/canvas.rs` so finished strokes and the HUD are cached in `committed_rgba` and never re-rasterized during pointer drag.
- Added persistent `committed_rgba` and `frame_rgba` buffers in `src/overlay.rs` (eliminating per-frame ~4 MB heap allocations), single-pass RGBA→BGRA copy into triple-buffered `SlotPool`, dirty-rectangle `surface.damage_buffer`, and `frame_pending` vsync pacing via `wl_surface.frame`.

### 2026-11-26 — Single Stripped Executable & Local Install
- Added `[profile.release]` (`strip = true`, `lto = "thin"`, `codegen-units = 1`, `panic = "abort"`) in `Cargo.toml` to produce a compact single stripped executable (`target/release/losa`).
- Installed `losa` to `~/.local/bin/losa` for direct invocation from anywhere in `$PATH`.

### 2026-11-26 — Initial Implementation & Release
- **Files created**:
  - `Cargo.toml` — Rust package manifest (`smithay-client-toolkit`, `wayland-client`, `wayland-protocols-wlr`, `tiny-skia`, `ratatui`, `crossterm`, `clap`, `serde`, `serde_json`).
  - `src/theme.rs` — System theme & KDE `kdeglobals` accent color / dark mode detector (`Theme::detect`).
  - `src/canvas.rs` — Drawing data model (`Tool`, `Annotation`, `CanvasState`), smooth Bezier pen, highlighter, arrow, line, rect, circle, eraser, and macOS-style dot cursor renderer (`render_dot_cursor`).
  - `src/ipc.rs` — Unix domain socket IPC protocol (`IpcCommand`, `OverlayState`, `IpcResponse`) at `$XDG_RUNTIME_DIR/losa.sock`.
  - `src/overlay.rs` — Wayland `zwlr_layer_shell_v1` overlay, SHM buffer management, dot cursor surface, floating HUD pill, keyboard/mouse input, passthrough `wl_region` toggling, and non-blocking IPC polling.
  - `src/tui.rs` — `ratatui` TUI controller + live desktop preview + standalone TUI scratchpad.
  - `src/main.rs` — `clap` CLI entry point.
  - `README.md` — Project documentation, features, installation, usage, and keyboard shortcuts.
  - `.gitignore` — Excludes `/target/` and backup files.
- **Verification**:
  - `cargo build --release` succeeded.
  - Verified CLI help (`./target/release/losa --help`) and Wayland overlay + IPC lifecycle.
