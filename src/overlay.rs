use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::delegate_compositor;
use smithay_client_toolkit::delegate_keyboard;
use smithay_client_toolkit::delegate_layer;
use smithay_client_toolkit::delegate_output;
use smithay_client_toolkit::delegate_pointer;
use smithay_client_toolkit::delegate_registry;
use smithay_client_toolkit::delegate_seat;
use smithay_client_toolkit::delegate_shm;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::registry_handlers;
use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers};
use smithay_client_toolkit::seat::pointer::{
    CursorIcon, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer,
    BTN_LEFT, BTN_RIGHT,
};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use tiny_skia::{Color, Paint, PathBuilder, PixmapMut, Rect, Transform};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::wp::tablet::zv2::client::{
    zwp_tablet_manager_v2::ZwpTabletManagerV2,
    zwp_tablet_pad_v2::ZwpTabletPadV2,
    zwp_tablet_seat_v2::{self, ZwpTabletSeatV2},
    zwp_tablet_tool_v2::{self, ZwpTabletToolV2},
    zwp_tablet_v2::ZwpTabletV2,
};

use crate::canvas::{
    indicator_bounds, render_dot_cursor, render_eraser_trail, rgba_to_bgra_inplace, CanvasState,
    EraserMode, Tool, TrailPoint,
};
use crate::config::{load_config, save_config, LosaConfig};
use crate::ipc::{bind_listener, socket_path, IpcCommand, IpcResponse, OverlayState};
use crate::theme::{rgba_to_hex, Rgba, Theme, ThemeMode};


const CURSOR_SIZE: u32 = 64;
const BTN_TOUCH: u32 = 0x14a;

#[derive(Debug, Clone, Copy)]
pub(crate) struct HudButton {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub action: HudAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShortcutAction {
    TogglePassthrough,
    ToggleCursorDot,
    ToggleHud,
    OpenSettings,
    Undo,
    Redo,
    Clear,
    SwapColors,
    ToolPen,
    ToolHighlighter,
    ToolArrow,
    ToolLine,
    ToolRect,
    ToolCircle,
    ToolEraser,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickerDrag {
    Sv,
    Hue,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum HudAction {
    ToggleMode,
    SelectTool(Tool),
    SelectColor(usize),
    Undo,
    Clear,
    ToggleSettings,
    ToggleEraserMode,
    CycleThemeMode,
    ToggleCursorDot,
    ToggleHud,
    SetSlotColor(Rgba),
    SetCustomAccent(Option<Rgba>),
    UsePickerAsAccent,
    ResetPalette,
    ResetShortcuts,
    StartRebind(ShortcutAction),
    WidthDown,
    WidthUp,
    Quit,
}

impl HudButton {
    pub(crate) fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

struct LosaApp {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor_state: CompositorState,
    shm: Shm,
    layer_shell: LayerShell,

    layer_surface: LayerSurface,
    pool: SlotPool,
    cursor_pool: SlotPool,
    cursor_surface: wl_surface::WlSurface,

    pointer: Option<ThemedPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    tablet_manager: Option<ZwpTabletManagerV2>,
    tablet_seats: Vec<ZwpTabletSeatV2>,
    tablet_down: bool,
    tablet_on_surface: bool,
    last_pointer_serial: u32,
    pointer_pos: (f32, f32),
    pointer_inside: bool,
    keyboard_focused: bool,
    cursor_dirty: bool,
    eraser_trail: VecDeque<(f32, f32, Instant)>,
    modifiers: Modifiers,

    width: u32,
    height: u32,
    configured: bool,
    needs_redraw: bool,
    committed_dirty: bool,
    frame_pending: bool,
    last_draw_time: Instant,
    exit: bool,

    committed_rgba: Vec<u8>,
    committed_bgra: Vec<u8>,
    patch_rgba: Vec<u8>,
    prev_active_rect: Option<(i32, i32, i32, i32)>,

    passthrough: bool,
    niri_global_bind_active: bool,
    settings_open: bool,
    erasing_instant: bool,
    selected_color_slot: usize,
    rebinding: Option<ShortcutAction>,
    config: LosaConfig,
    canvas: CanvasState,
    theme: Theme,
    hud_buttons: Vec<HudButton>,
    hud_rect: (i32, i32, i32, i32),
    hover_btn_idx: Option<usize>,
    pressed_btn_idx: Option<usize>,
    picker_hsv: (f32, f32, f32),
    picker_drag: Option<PickerDrag>,
    picker_sv_rect: (f32, f32, f32, f32),
    picker_hue_rect: (f32, f32, f32, f32),
    last_toggle_time: Instant,

    ipc_listener: Option<UnixListener>,
}

pub fn run_overlay(theme_override: Option<ThemeMode>) -> Result<(), String> {
    let conn = Connection::connect_to_env()
        .map_err(|e| format!("Failed to connect to Wayland display: {e}"))?;
    let (globals, mut event_queue) =
        registry_queue_init(&conn).map_err(|e| format!("Wayland registry init failed: {e}"))?;
    let qh = event_queue.handle();

    let compositor_state =
        CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor missing: {e}"))?;
    let layer_shell = LayerShell::bind(&globals, &qh)
        .map_err(|e| format!("zwlr_layer_shell_v1 not supported by compositor: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm missing: {e}"))?;

    let surface = compositor_state.create_surface(&qh);
    let layer_surface = layer_shell.create_layer_surface(
        &qh,
        surface,
        Layer::Overlay,
        Some("losa-overlay"),
        None,
    );
    layer_surface.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
    layer_surface.set_exclusive_zone(-1);
    layer_surface.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    layer_surface.commit();

    let pool = SlotPool::new(1920 * 1080 * 4 * 2, &shm)
        .map_err(|e| format!("Failed to create SHM pool: {e}"))?;
    let cursor_pool = SlotPool::new((CURSOR_SIZE * CURSOR_SIZE * 4 * 2) as usize, &shm)
        .map_err(|e| format!("Failed to create cursor SHM pool: {e}"))?;
    let cursor_surface = compositor_state.create_surface(&qh);

    let cfg = load_config();
    let theme_mode = theme_override.unwrap_or(cfg.theme_mode);
    let mut theme = Theme::detect_with_mode(theme_mode);
    theme.apply_custom_palette(&cfg.custom_palette);
    theme.apply_custom_accent(cfg.custom_accent.as_deref());
    let mut canvas = CanvasState::new(theme.palette[0]);
    let init_hsv = rgba_to_hsv(canvas.color);
    canvas.eraser_mode = cfg.eraser_mode;
    let ipc_listener = bind_listener().ok();
    let _tray = crate::tray::spawn_tray();
    let tablet_manager = globals.bind::<ZwpTabletManagerV2, _, _>(&qh, 1..=1, ()).ok();
    let seat_state = SeatState::new(&globals, &qh);
    let mut tablet_seats = Vec::new();
    if let Some(tm) = &tablet_manager {
        for seat in seat_state.seats() {
            tablet_seats.push(tm.get_tablet_seat(&seat, &qh, ()));
        }
    }

    let mut app = LosaApp {
        registry_state: RegistryState::new(&globals),
        seat_state,
        output_state: OutputState::new(&globals, &qh),
        compositor_state,
        shm,
        layer_shell,
        layer_surface,
        pool,
        cursor_pool,
        cursor_surface,
        pointer: None,
        keyboard: None,
        tablet_manager,
        tablet_seats,
        tablet_down: false,
        tablet_on_surface: false,
        last_pointer_serial: 0,
        pointer_pos: (0.0, 0.0),
        pointer_inside: false,
        keyboard_focused: false,
        cursor_dirty: true,
        eraser_trail: VecDeque::new(),
        modifiers: Modifiers::default(),
        width: 1920,
        height: 1080,
        configured: false,
        needs_redraw: false,
        committed_dirty: true,
        frame_pending: false,
        last_draw_time: Instant::now() - Duration::from_secs(1),
        exit: false,
        committed_rgba: Vec::new(),
        committed_bgra: Vec::new(),
        patch_rgba: Vec::new(),
        prev_active_rect: None,
        passthrough: false,
        niri_global_bind_active: sync_niri_toggle_bind(&cfg.shortcuts.toggle_passthrough),
        settings_open: false,
        erasing_instant: false,
        selected_color_slot: 0,
        rebinding: None,
        config: cfg,
        canvas,
        theme,
        hud_buttons: Vec::new(),
        hud_rect: (0, 0, 0, 0),
        hover_btn_idx: None,
        pressed_btn_idx: None,
        picker_hsv: init_hsv,
        picker_drag: None,
        picker_sv_rect: (0.0, 0.0, 0.0, 0.0),
        picker_hue_rect: (0.0, 0.0, 0.0, 0.0),
        last_toggle_time: Instant::now() - Duration::from_secs(1),
        ipc_listener,
    };

    while !app.exit {
        event_queue
            .dispatch_pending(&mut app)
            .map_err(|e| format!("Wayland dispatch error: {e}"))?;

        app.poll_ipc(&qh);

        let now = Instant::now();
        let had_trail = !app.eraser_trail.is_empty();
        while let Some(&(_, _, t)) = app.eraser_trail.front() {
            if now.duration_since(t) > Duration::from_millis(180) {
                app.eraser_trail.pop_front();
            } else {
                break;
            }
        }
        if had_trail {
            app.needs_redraw = true;
        }

        if app.frame_pending && app.last_draw_time.elapsed() >= Duration::from_millis(40) {
            app.frame_pending = false;
        }

        if app.configured && app.needs_redraw && !app.frame_pending {
            app.draw(&qh);
            app.needs_redraw = false;
        }

        if app.cursor_dirty && app.pointer_inside {
            app.update_cursor(&conn);
            app.cursor_dirty = false;
        }

        let _ = conn.flush();

        if let Some(guard) = event_queue.prepare_read() {
            // Brief non-blocking poll so IPC commands are responsive without burning CPU
            let fd = guard.connection_fd();
            if wait_fd_readable(fd, Duration::from_millis(16)) {
                let _ = guard.read();
            } else {
                drop(guard);
            }
        }
    }

    clear_niri_toggle_bind();
    let sock = socket_path();
    if sock.exists() {
        let _ = std::fs::remove_file(sock);
    }
    Ok(())
}

#[cfg(unix)]
fn wait_fd_readable(fd: std::os::fd::BorrowedFd<'_>, timeout: Duration) -> bool {
    use std::os::fd::AsRawFd;
    let raw = fd.as_raw_fd();
    unsafe {
        let mut readfds: libc_shim::FdSet = std::mem::zeroed();
        libc_shim::fd_zero(&mut readfds);
        libc_shim::fd_set(raw, &mut readfds);
        let mut tv = libc_shim::TimeVal {
            tv_sec: timeout.as_secs() as i64,
            tv_usec: timeout.subsec_micros() as i64,
        };
        let ret = libc_shim::select(raw + 1, &mut readfds, std::ptr::null_mut(), std::ptr::null_mut(), &mut tv);
        ret > 0
    }
}

mod libc_shim {
    #[repr(C)]
    pub struct FdSet {
        fds_bits: [u64; 16],
    }

    #[repr(C)]
    pub struct TimeVal {
        pub tv_sec: i64,
        pub tv_usec: i64,
    }

    pub unsafe fn fd_zero(set: &mut FdSet) {
        for word in &mut set.fds_bits {
            *word = 0;
        }
    }

    pub unsafe fn fd_set(fd: i32, set: &mut FdSet) {
        if fd >= 0 && (fd as usize) < 1024 {
            let idx = (fd as usize) / 64;
            let bit = (fd as usize) % 64;
            set.fds_bits[idx] |= 1u64 << bit;
        }
    }

    unsafe extern "C" {
        pub fn select(
            nfds: i32,
            readfds: *mut FdSet,
            writefds: *mut FdSet,
            exceptfds: *mut FdSet,
            timeout: *mut TimeVal,
        ) -> i32;
    }
}

impl LosaApp {
    fn state_snapshot(&self) -> OverlayState {
        OverlayState {
            passthrough: self.passthrough,
            tool: self.canvas.tool,
            eraser_mode: self.canvas.eraser_mode,
            theme_mode: self.theme.mode,
            show_cursor_dot: self.config.show_cursor_dot,
            hide_hud: self.config.hide_hud,
            settings_open: self.settings_open,
            color: self.canvas.color,
            width: self.canvas.width,
            stroke_count: self.canvas.strokes.len(),
            redo_count: self.canvas.redo_stack.len(),
            screen_size: (self.width, self.height),
            strokes: self.canvas.strokes.clone(),
        }
    }

    fn poll_ipc(&mut self, qh: &QueueHandle<Self>) {
        let Some(listener) = self.ipc_listener.take() else {
            return;
        };
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let mut reader = BufReader::new(match stream.try_clone() {
                        Ok(s) => s,
                        Err(_) => continue,
                    });
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_ok() {
                        let resp = match serde_json::from_str::<IpcCommand>(line.trim()) {
                            Ok(cmd) => {
                                self.apply_ipc_command(cmd, qh);
                                IpcResponse::Ok(self.state_snapshot())
                            }
                            Err(e) => IpcResponse::Error(format!("Invalid command: {e}")),
                        };
                        if let Ok(mut out) = serde_json::to_string(&resp) {
                            out.push('\n');
                            let _ = stream.write_all(out.as_bytes());
                            let _ = stream.flush();
                        }
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        self.ipc_listener = Some(listener);
    }

    fn apply_ipc_command(&mut self, cmd: IpcCommand, qh: &QueueHandle<Self>) {
        match cmd {
            IpcCommand::Ping | IpcCommand::GetState => {}
            IpcCommand::TogglePassthrough => {
                self.set_passthrough(!self.passthrough, qh);
            }
            IpcCommand::SetPassthrough(p) => {
                self.set_passthrough(p, qh);
            }
            IpcCommand::SetTool(t) => {
                self.canvas.tool = t;
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::SetColor(c) => {
                self.canvas.color = c;
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::SetWidth(w) => {
                self.canvas.width = w.clamp(1.0, 32.0);
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::SetEraserMode(m) => {
                self.canvas.eraser_mode = m;
                self.config.eraser_mode = m;
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::ToggleEraserMode => {
                let m = self.canvas.eraser_mode.toggle();
                self.canvas.eraser_mode = m;
                self.config.eraser_mode = m;
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::SetThemeMode(tm) => {
                self.theme = Theme::detect_with_mode(tm);
                self.theme.apply_custom_palette(&self.config.custom_palette);
                self.theme
                    .apply_custom_accent(self.config.custom_accent.as_deref());
                self.config.theme_mode = tm;
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::CycleThemeMode => {
                let tm = self.theme.mode.cycle();
                self.theme = Theme::detect_with_mode(tm);
                self.theme.apply_custom_palette(&self.config.custom_palette);
                self.theme
                    .apply_custom_accent(self.config.custom_accent.as_deref());
                self.config.theme_mode = tm;
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::ToggleCursorDot => {
                self.config.show_cursor_dot = !self.config.show_cursor_dot;
                save_config(&self.config);
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::ToggleHud => {
                self.config.hide_hud = !self.config.hide_hud;
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::SetSettingsOpen(open) => {
                self.settings_open = open;
                self.rebinding = None;
                if open && self.passthrough {
                    self.set_passthrough(false, qh);
                }
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::Undo => {
                if self.canvas.undo() {
                    self.committed_dirty = true;
                    self.needs_redraw = true;
                }
            }
            IpcCommand::Redo => {
                if self.canvas.redo() {
                    self.committed_dirty = true;
                    self.needs_redraw = true;
                }
            }
            IpcCommand::Clear => {
                if self.canvas.clear() {
                    self.committed_dirty = true;
                    self.needs_redraw = true;
                }
            }
            IpcCommand::Quit => {
                self.exit = true;
            }
        }
    }

    fn sync_keyboard_interactivity(&self) {
        if !self.passthrough || self.rebinding.is_some() {
            self.layer_surface
                .set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        } else {
            self.layer_surface
                .set_keyboard_interactivity(KeyboardInteractivity::None);
        }
        self.layer_surface.commit();
    }

    fn apply_picker_at(&mut self, x: f32, y: f32, drag: PickerDrag) {
        match drag {
            PickerDrag::Sv => {
                let (rx, ry, rw, rh) = self.picker_sv_rect;
                if rw <= 1.0 || rh <= 1.0 {
                    return;
                }
                let s = ((x - rx) / rw).clamp(0.0, 1.0);
                let v = 1.0 - ((y - ry) / rh).clamp(0.0, 1.0);
                self.picker_hsv.1 = s;
                self.picker_hsv.2 = v;
            }
            PickerDrag::Hue => {
                let (_, ry, _, rh) = self.picker_hue_rect;
                if rh <= 1.0 {
                    return;
                }
                let h = (((y - ry) / rh).clamp(0.0, 1.0)) * 360.0;
                self.picker_hsv.0 = h;
            }
        }
        let rgba = hsv_to_rgba(self.picker_hsv.0, self.picker_hsv.1, self.picker_hsv.2);
        let slot = self.selected_color_slot.min(5);
        if slot < self.theme.palette.len() {
            self.theme.palette[slot] = rgba;
        }
        self.canvas.color = rgba;
        self.cursor_dirty = true;
        self.config.custom_palette = self
            .theme
            .palette
            .iter()
            .take(6)
            .map(|&c| rgba_to_hex(c))
            .collect();
        save_config(&self.config);
        self.committed_dirty = true;
        self.needs_redraw = true;
    }

    fn finish_rebind(&mut self, target_action: ShortcutAction, key_name: String) {
        self.rebinding = None;
        match target_action {
            ShortcutAction::TogglePassthrough => {
                self.config.shortcuts.toggle_passthrough = key_name;
                self.niri_global_bind_active =
                    sync_niri_toggle_bind(&self.config.shortcuts.toggle_passthrough);
            }
            ShortcutAction::ToggleCursorDot => {
                self.config.shortcuts.toggle_cursor_dot = key_name;
            }
            ShortcutAction::ToggleHud => {
                self.config.shortcuts.toggle_hud = key_name;
            }
            ShortcutAction::OpenSettings => {
                self.config.shortcuts.open_settings = key_name;
            }
            ShortcutAction::Undo => self.config.shortcuts.undo = key_name,
            ShortcutAction::Redo => self.config.shortcuts.redo = key_name,
            ShortcutAction::Clear => self.config.shortcuts.clear = key_name,
            ShortcutAction::SwapColors => self.config.shortcuts.swap_colors = key_name,
            ShortcutAction::ToolPen => self.config.shortcuts.tool_pen = key_name,
            ShortcutAction::ToolHighlighter => {
                self.config.shortcuts.tool_highlighter = key_name;
            }
            ShortcutAction::ToolArrow => self.config.shortcuts.tool_arrow = key_name,
            ShortcutAction::ToolLine => self.config.shortcuts.tool_line = key_name,
            ShortcutAction::ToolRect => self.config.shortcuts.tool_rect = key_name,
            ShortcutAction::ToolCircle => self.config.shortcuts.tool_circle = key_name,
            ShortcutAction::ToolEraser => self.config.shortcuts.tool_eraser = key_name,
            ShortcutAction::Quit => self.config.shortcuts.quit = key_name,
        }
        save_config(&self.config);
        self.sync_keyboard_interactivity();
        self.committed_dirty = true;
        self.needs_redraw = true;
    }

    fn apply_shortcut_name(&mut self, name: &str, qh: &QueueHandle<Self>) -> bool {
        let sc = &self.config.shortcuts;
        if name.eq_ignore_ascii_case(&sc.toggle_passthrough) {
            self.set_passthrough(!self.passthrough, qh);
            return true;
        }
        if name.eq_ignore_ascii_case(&sc.toggle_cursor_dot) {
            self.config.show_cursor_dot = !self.config.show_cursor_dot;
            save_config(&self.config);
            self.cursor_dirty = true;
            self.committed_dirty = true;
            self.needs_redraw = true;
            return true;
        }
        if name.eq_ignore_ascii_case(&sc.toggle_hud) {
            self.config.hide_hud = !self.config.hide_hud;
            save_config(&self.config);
            self.committed_dirty = true;
            self.needs_redraw = true;
            return true;
        }
        if name.eq_ignore_ascii_case(&sc.open_settings) {
            self.settings_open = !self.settings_open;
            self.committed_dirty = true;
            self.needs_redraw = true;
            return true;
        }
        if name.eq_ignore_ascii_case(&sc.quit) {
            self.exit = true;
            return true;
        }
        if name.eq_ignore_ascii_case(&sc.undo) {
            if self.canvas.undo() {
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            return true;
        }
        if name.eq_ignore_ascii_case(&sc.redo) {
            if self.canvas.redo() {
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            return true;
        }
        if name.eq_ignore_ascii_case(&sc.clear) {
            if self.canvas.clear() {
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            return true;
        }
        if name.eq_ignore_ascii_case(&sc.swap_colors) {
            let next_slot = if self.selected_color_slot == 0 { 1 } else { 0 };
            if let Some(&c) = self.theme.palette.get(next_slot) {
                self.selected_color_slot = next_slot;
                self.canvas.color = c;
                self.picker_hsv = rgba_to_hsv(c);
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            return true;
        }
        let tool_match = [
            (&sc.tool_pen, Tool::Pen),
            (&sc.tool_highlighter, Tool::Highlighter),
            (&sc.tool_arrow, Tool::Arrow),
            (&sc.tool_line, Tool::Line),
            (&sc.tool_rect, Tool::Rect),
            (&sc.tool_circle, Tool::Circle),
            (&sc.tool_eraser, Tool::Eraser),
        ]
        .into_iter()
        .find(|(bind, _)| name.eq_ignore_ascii_case(bind))
        .map(|(_, tool)| tool);
        if let Some(tool) = tool_match {
            self.canvas.tool = tool;
            self.cursor_dirty = true;
            self.committed_dirty = true;
            self.needs_redraw = true;
            return true;
        }
        false
    }

    fn set_passthrough(&mut self, passthrough: bool, _qh: &QueueHandle<Self>) {
        if self.passthrough == passthrough {
            return;
        }
        if self.last_toggle_time.elapsed() < Duration::from_millis(120) {
            return;
        }
        self.last_toggle_time = Instant::now();
        self.passthrough = passthrough;
        self.canvas.active = None;
        self.update_input_region();
        self.sync_keyboard_interactivity();
        self.cursor_dirty = true;
        self.committed_dirty = true;
        self.needs_redraw = true;
    }

    fn update_input_region(&self) {
        if self.passthrough {
            if let Ok(region) = Region::new(&self.compositor_state) {
                let (x, y, w, h) = self.hud_rect;
                if w > 0 && h > 0 {
                    region.add(x, y, w, h);
                }
                self.layer_surface
                    .wl_surface()
                    .set_input_region(Some(region.wl_region()));
            }
        } else {
            self.layer_surface.wl_surface().set_input_region(None);
        }
    }

    fn update_cursor(&mut self, conn: &Connection) {
        let Some(pointer) = &self.pointer else {
            return;
        };
        if self.passthrough || (!self.config.show_cursor_dot && self.canvas.tool != Tool::Eraser) {
            let _ = pointer.set_cursor(conn, CursorIcon::Default);
            return;
        }

        let stride = (CURSOR_SIZE * 4) as i32;
        let Ok((buffer, canvas)) = self.cursor_pool.create_buffer(
            CURSOR_SIZE as i32,
            CURSOR_SIZE as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            let _ = pointer.set_cursor(conn, CursorIcon::Default);
            return;
        };

        let mut pixmap = render_dot_cursor(
            CURSOR_SIZE,
            self.canvas.color,
            self.canvas.width,
            self.canvas.tool,
        );
        rgba_to_bgra_inplace(pixmap.data_mut());
        canvas[..pixmap.data().len()].copy_from_slice(pixmap.data());

        let hotspot = (CURSOR_SIZE / 2) as i32;
        self.cursor_surface.attach(Some(buffer.wl_buffer()), 0, 0);
        self.cursor_surface
            .damage_buffer(0, 0, CURSOR_SIZE as i32, CURSOR_SIZE as i32);
        self.cursor_surface.commit();
        pointer.pointer().set_cursor(
            self.last_pointer_serial,
            Some(&self.cursor_surface),
            hotspot,
            hotspot,
        );
    }

    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let width = self.width.max(1);
        let height = self.height.max(1);
        let stride = (width * 4) as i32;
        let needed = (stride * height as i32) as usize;
        if self.pool.len() < needed * 3 {
            let _ = self.pool.resize(needed * 3);
        }

        let mut full_damage = false;
        if self.committed_dirty || self.committed_rgba.len() != needed {
            self.committed_rgba.resize(needed, 0);
            self.committed_rgba.fill(0);
            if let Some(mut pixmap) = PixmapMut::from_bytes(&mut self.committed_rgba, width, height) {
                if !self.passthrough {
                    self.canvas.render_committed(&mut pixmap);
                }
                let mut buttons = std::mem::take(&mut self.hud_buttons);
                let mut hud_rect = self.hud_rect;
                let mut sv_rect = self.picker_sv_rect;
                let mut hue_rect = self.picker_hue_rect;
                let hover_pos = if self.pointer_inside {
                    Some(self.pointer_pos)
                } else {
                    None
                };
                draw_hud_into(
                    &mut pixmap,
                    width,
                    self.passthrough,
                    self.settings_open,
                    self.config.hide_hud,
                    self.config.show_cursor_dot,
                    self.selected_color_slot,
                    self.rebinding,
                    &self.config.shortcuts,
                    self.canvas.tool,
                    self.canvas.eraser_mode,
                    self.canvas.width,
                    self.canvas.color,
                    self.picker_hsv,
                    self.config.custom_accent.is_some(),
                    &self.theme,
                    hover_pos,
                    self.pressed_btn_idx.is_some(),
                    &mut buttons,
                    &mut hud_rect,
                    &mut sv_rect,
                    &mut hue_rect,
                );
                self.hud_buttons = buttons;
                self.hud_rect = hud_rect;
                self.picker_sv_rect = sv_rect;
                self.picker_hue_rect = hue_rect;
            }
            self.committed_bgra.resize(needed, 0);
            for (src, dst) in self
                .committed_rgba
                .chunks_exact(4)
                .zip(self.committed_bgra.chunks_exact_mut(4))
            {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = src[3];
            }
            self.committed_dirty = false;
            full_damage = true;
        }

        let now = Instant::now();
        let trail_pts: Vec<TrailPoint> = self
            .eraser_trail
            .iter()
            .filter_map(|&(tx, ty, t)| {
                let age = now.duration_since(t).as_secs_f32();
                if age <= 0.18 {
                    Some(TrailPoint {
                        x: tx,
                        y: ty,
                        freshness: (1.0 - age / 0.18).clamp(0.0, 1.0),
                    })
                } else {
                    None
                }
            })
            .collect();

        let active_rect = self.canvas.active_bounds(width, height);
        let ind_rect = indicator_bounds(None, &trail_pts, self.canvas.width, width, height);
        let curr_active_rect = union_rect(active_rect, ind_rect);

        let Ok((buffer, buf_slice)) = self.pool.create_buffer(
            width as i32,
            height as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return;
        };

        // Fast SIMD memcpy of pre-swizzled committed layer
        buf_slice[..needed].copy_from_slice(&self.committed_bgra);

        // If an active stroke or eraser trail is visible, rasterize & swizzle ONLY its bounding patch
        let dirty_patch = union_rect(self.prev_active_rect, curr_active_rect);
        if let Some((px, py, pw, ph)) = curr_active_rect {
            let pw_u = pw as u32;
            let ph_u = ph as u32;
            let patch_bytes = (pw_u * ph_u * 4) as usize;
            self.patch_rgba.resize(patch_bytes, 0);

            let row_bytes = (pw_u * 4) as usize;
            let full_stride = (width * 4) as usize;
            let x_off = (px as usize) * 4;
            for row in 0..ph as usize {
                let src_start = (py as usize + row) * full_stride + x_off;
                let dst_start = row * row_bytes;
                self.patch_rgba[dst_start..dst_start + row_bytes]
                    .copy_from_slice(&self.committed_rgba[src_start..src_start + row_bytes]);
            }

            if let Some(mut patch_pixmap) = PixmapMut::from_bytes(&mut self.patch_rgba, pw_u, ph_u) {
                let dx = -(px as f32);
                let dy = -(py as f32);
                self.canvas.render_active_translated(&mut patch_pixmap, dx, dy);
                if !trail_pts.is_empty() {
                    render_eraser_trail(&mut patch_pixmap, &trail_pts, dx, dy);
                }
            }

            for row in 0..ph as usize {
                let src_start = row * row_bytes;
                let dst_start = (py as usize + row) * full_stride + x_off;
                for (src, dst) in self.patch_rgba[src_start..src_start + row_bytes]
                    .chunks_exact(4)
                    .zip(buf_slice[dst_start..dst_start + row_bytes].chunks_exact_mut(4))
                {
                    dst[0] = src[2];
                    dst[1] = src[1];
                    dst[2] = src[0];
                    dst[3] = src[3];
                }
            }
        }

        let (dmg_x, dmg_y, dmg_w, dmg_h) = if full_damage {
            (0, 0, width as i32, height as i32)
        } else {
            dirty_patch.unwrap_or((0, 0, width as i32, height as i32))
        };
        self.prev_active_rect = curr_active_rect;

        let surface = self.layer_surface.wl_surface();
        surface.attach(Some(buffer.wl_buffer()), 0, 0);
        surface.damage_buffer(dmg_x, dmg_y, dmg_w, dmg_h);
        surface.frame(qh, surface.clone());
        self.frame_pending = true;
        self.last_draw_time = Instant::now();
        surface.commit();

        if self.passthrough {
            self.update_input_region();
        }
    }

    fn handle_hud_click(&mut self, x: f32, y: f32, qh: &QueueHandle<Self>) -> bool {
        if self.settings_open {
            let (sx, sy, sw, sh) = self.picker_sv_rect;
            if x >= sx && x <= sx + sw && y >= sy && y <= sy + sh {
                self.picker_drag = Some(PickerDrag::Sv);
                self.apply_picker_at(x, y, PickerDrag::Sv);
                return true;
            }
            let (hx, hy, hw, hh) = self.picker_hue_rect;
            if x >= hx && x <= hx + hw && y >= hy && y <= hy + hh {
                self.picker_drag = Some(PickerDrag::Hue);
                self.apply_picker_at(x, y, PickerDrag::Hue);
                return true;
            }
        }
        let hit = self
            .hud_buttons
            .iter()
            .find(|b| b.contains(x, y))
            .map(|b| b.action);
        let Some(action) = hit else {
            return false;
        };
        match action {
            HudAction::ToggleMode => self.set_passthrough(!self.passthrough, qh),
            HudAction::SelectTool(t) => {
                self.canvas.tool = t;
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::SelectColor(idx) => {
                if let Some(&c) = self.theme.palette.get(idx) {
                    self.selected_color_slot = idx;
                    self.canvas.color = c;
                    self.picker_hsv = rgba_to_hsv(c);
                    self.cursor_dirty = true;
                    self.committed_dirty = true;
                    self.needs_redraw = true;
                }
            }
            HudAction::Undo => {
                if self.canvas.undo() {
                    self.committed_dirty = true;
                    self.needs_redraw = true;
                }
            }
            HudAction::Clear => {
                if self.canvas.clear() {
                    self.committed_dirty = true;
                    self.needs_redraw = true;
                }
            }
            HudAction::ToggleSettings => {
                self.settings_open = !self.settings_open;
                self.rebinding = None;
                self.sync_keyboard_interactivity();
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::ToggleEraserMode => {
                let m = self.canvas.eraser_mode.toggle();
                self.canvas.eraser_mode = m;
                self.config.eraser_mode = m;
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::CycleThemeMode => {
                let tm = self.theme.mode.cycle();
                self.theme = Theme::detect_with_mode(tm);
                self.theme.apply_custom_palette(&self.config.custom_palette);
                self.theme
                    .apply_custom_accent(self.config.custom_accent.as_deref());
                self.config.theme_mode = tm;
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::ToggleCursorDot => {
                self.config.show_cursor_dot = !self.config.show_cursor_dot;
                save_config(&self.config);
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::ToggleHud => {
                self.config.hide_hud = !self.config.hide_hud;
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::SetSlotColor(rgba) => {
                let slot = self.selected_color_slot.min(5);
                if slot < self.theme.palette.len() {
                    self.theme.palette[slot] = rgba;
                    self.canvas.color = rgba;
                    self.picker_hsv = rgba_to_hsv(rgba);
                    self.cursor_dirty = true;
                    self.config.custom_palette = self
                        .theme
                        .palette
                        .iter()
                        .take(6)
                        .map(|&c| rgba_to_hex(c))
                        .collect();
                    save_config(&self.config);
                    self.committed_dirty = true;
                    self.needs_redraw = true;
                }
            }
            HudAction::SetCustomAccent(opt_rgba) => {
                self.config.custom_accent = opt_rgba.map(rgba_to_hex);
                self.theme = Theme::detect_with_mode(self.theme.mode);
                self.theme.apply_custom_palette(&self.config.custom_palette);
                self.theme
                    .apply_custom_accent(self.config.custom_accent.as_deref());
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::UsePickerAsAccent => {
                self.config.custom_accent = Some(rgba_to_hex(self.canvas.color));
                self.theme = Theme::detect_with_mode(self.theme.mode);
                self.theme.apply_custom_palette(&self.config.custom_palette);
                self.theme
                    .apply_custom_accent(self.config.custom_accent.as_deref());
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::ResetPalette => {
                self.config.custom_palette.clear();
                self.theme = Theme::detect_with_mode(self.theme.mode);
                self.theme
                    .apply_custom_accent(self.config.custom_accent.as_deref());
                if let Some(&c) = self.theme.palette.get(self.selected_color_slot) {
                    self.canvas.color = c;
                    self.picker_hsv = rgba_to_hsv(c);
                }
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::ResetShortcuts => {
                self.config.shortcuts = crate::config::ShortcutConfig::default();
                self.rebinding = None;
                self.niri_global_bind_active =
                    sync_niri_toggle_bind(&self.config.shortcuts.toggle_passthrough);
                self.sync_keyboard_interactivity();
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::StartRebind(action) => {
                self.rebinding = if self.rebinding == Some(action) {
                    None
                } else {
                    Some(action)
                };
                self.sync_keyboard_interactivity();
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::WidthDown => {
                self.canvas.width = (self.canvas.width - 1.0).clamp(1.0, 32.0);
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::WidthUp => {
                self.canvas.width = (self.canvas.width + 1.0).clamp(1.0, 32.0);
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::Quit => self.exit = true,
        }
        true
    }
}

pub(crate) fn union_rect(
    a: Option<(i32, i32, i32, i32)>,
    b: Option<(i32, i32, i32, i32)>,
) -> Option<(i32, i32, i32, i32)> {
    match (a, b) {
        (Some((ax, ay, aw, ah)), Some((bx, by, bw, bh))) => {
            let x0 = ax.min(bx);
            let y0 = ay.min(by);
            let x1 = (ax + aw).max(bx + bw);
            let y1 = (ay + ah).max(by + bh);
            Some((x0, y0, x1 - x0, y1 - y0))
        }
        (Some(r), None) | (None, Some(r)) => Some(r),
        (None, None) => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_hud_into(
    pixmap: &mut PixmapMut<'_>,
    width: u32,
    passthrough: bool,
    settings_open: bool,
    hide_hud: bool,
    show_cursor_dot: bool,
    selected_color_slot: usize,
    rebinding: Option<ShortcutAction>,
    shortcuts: &crate::config::ShortcutConfig,
    active_tool: Tool,
    eraser_mode: EraserMode,
    brush_width: f32,
    active_color: Rgba,
    picker_hsv: (f32, f32, f32),
    has_custom_accent: bool,
    theme: &Theme,
    hover_pos: Option<(f32, f32)>,
    pointer_down: bool,
    hud_buttons: &mut Vec<HudButton>,
    hud_rect: &mut (i32, i32, i32, i32),
    sv_rect: &mut (f32, f32, f32, f32),
    hue_rect: &mut (f32, f32, f32, f32),
) {
    hud_buttons.clear();

    if hide_hud && !settings_open {
        *hud_rect = (0, 0, 0, 0);
        return;
    }

    let pill_w = 574.0_f32;
    let pill_h = 40.0_f32;
    let pill_x = ((width as f32) - pill_w) * 0.5;
    let pill_y = 14.0_f32;

    if !hide_hud {
        fill_rounded_rect(pixmap, pill_x, pill_y, pill_w, pill_h, 12.0, theme.bg);
        stroke_rounded_rect(
            pixmap,
            pill_x,
            pill_y,
            pill_w,
            pill_h,
            12.0,
            1.5,
            if passthrough { theme.border } else { theme.accent },
        );

        let mut cx = pill_x + 10.0;
        let cy = pill_y + 7.0;
        let bh = 26.0;

        let mode_w = 54.0;
        let mode_bg = if passthrough { theme.surface } else { theme.accent };
        let mode_fg = if passthrough { theme.text_muted } else { [255, 255, 255, 255] };
        fill_rounded_rect(pixmap, cx, cy, mode_w, bh, 7.0, mode_bg);
        draw_hud_text(
            pixmap,
            if passthrough { "PASS" } else { "DRAW" },
            cx + 8.0,
            cy + 7.0,
            12.0,
            mode_fg,
        );
        hud_buttons.push(HudButton {
            x: cx,
            y: cy,
            w: mode_w,
            h: bh,
            action: HudAction::ToggleMode,
        });
        cx += mode_w + 8.0;

        for tool in Tool::ALL {
            let tw = 28.0;
            let active = active_tool == tool;
            let bg = if active { theme.accent_soft } else { theme.surface };
            fill_rounded_rect(pixmap, cx, cy, tw, bh, 6.0, bg);
            if active {
                stroke_rounded_rect(pixmap, cx, cy, tw, bh, 6.0, 1.5, theme.accent);
            }
            let icon_col = if active { theme.accent } else { theme.text };
            draw_tool_icon(pixmap, tool, cx, cy, tw, bh, icon_col);
            hud_buttons.push(HudButton {
                x: cx,
                y: cy,
                w: tw,
                h: bh,
                action: HudAction::SelectTool(tool),
            });
            cx += tw + 4.0;
        }

        cx += 4.0;
        for (idx, &col) in theme.palette.iter().take(6).enumerate() {
            let sw = 18.0;
            let sy = cy + 4.0;
            let selected = active_color == col;
            fill_circle(pixmap, cx + sw * 0.5, sy + sw * 0.5, sw * 0.5, col);
            if selected {
                stroke_circle(
                    pixmap,
                    cx + sw * 0.5,
                    sy + sw * 0.5,
                    sw * 0.5 + 2.0,
                    1.6,
                    [255, 255, 255, 240],
                );
            }
            hud_buttons.push(HudButton {
                x: cx - 2.0,
                y: cy,
                w: sw + 4.0,
                h: bh,
                action: HudAction::SelectColor(idx),
            });
            cx += sw + 5.0;
        }

        cx += 4.0;
        let icon_actions: [(HudAction, f32, Rgba, fn(&mut PixmapMut<'_>, f32, f32, f32, f32, Rgba)); 4] = [
            (HudAction::Undo, 28.0, theme.surface, draw_undo_icon),
            (HudAction::Clear, 28.0, theme.surface, draw_clear_icon),
            (
                HudAction::ToggleSettings,
                28.0,
                if settings_open { theme.accent_soft } else { theme.surface },
                draw_gear_icon,
            ),
            (HudAction::Quit, 26.0, [120, 40, 44, 220], draw_close_icon),
        ];

        for (action, aw, bg, draw_fn) in icon_actions {
            fill_rounded_rect(pixmap, cx, cy, aw, bh, 6.0, bg);
            if matches!(action, HudAction::ToggleSettings) && settings_open {
                stroke_rounded_rect(pixmap, cx, cy, aw, bh, 6.0, 1.5, theme.accent);
            }
            let fg = if matches!(action, HudAction::ToggleSettings) && settings_open {
                theme.accent
            } else {
                theme.text
            };
            draw_fn(pixmap, cx, cy, aw, bh, fg);
            hud_buttons.push(HudButton {
                x: cx,
                y: cy,
                w: aw,
                h: bh,
                action,
            });
            cx += aw + 4.0;
        }
    }

    // Rich Settings Panel
    if settings_open {
        let sp_w = 560.0_f32;
        let sp_h = 398.0_f32;
        let sp_x = ((width as f32) - sp_w) * 0.5;
        let sp_y = if hide_hud { 24.0 } else { pill_y + pill_h + 8.0 };

        fill_rounded_rect(pixmap, sp_x, sp_y, sp_w, sp_h, 14.0, theme.bg);
        stroke_rounded_rect(pixmap, sp_x, sp_y, sp_w, sp_h, 14.0, 1.5, theme.accent);

        // Header
        draw_hud_text(pixmap, "LOSA SETTINGS", sp_x + 14.0, sp_y + 11.0, 13.0, theme.accent);
        let close_x = sp_x + sp_w - 34.0;
        let close_y = sp_y + 8.0;
        fill_rounded_rect(pixmap, close_x, close_y, 24.0, 22.0, 6.0, theme.surface);
        draw_close_icon(pixmap, close_x, close_y, 24.0, 22.0, theme.text);
        hud_buttons.push(HudButton {
            x: close_x,
            y: close_y,
            w: 24.0,
            h: 22.0,
            action: HudAction::ToggleSettings,
        });

        // Row 1: General Toggles (Eraser, Theme, Cursor Dot, Hide HUD, Brush Size)
        let r1y = sp_y + 38.0;
        let bh = 26.0;
        let mut sx = sp_x + 14.0;

        let em_w = 132.0;
        fill_rounded_rect(pixmap, sx, r1y, em_w, bh, 6.0, theme.surface);
        stroke_rounded_rect(pixmap, sx, r1y, em_w, bh, 6.0, 1.0, theme.accent);
        draw_hud_text(
            pixmap,
            match eraser_mode {
                EraserMode::Instant => "ERASER: INSTANT",
                EraserMode::Pixel => "ERASER: PIXEL",
            },
            sx + 8.0,
            r1y + 7.0,
            11.0,
            theme.accent,
        );
        hud_buttons.push(HudButton { x: sx, y: r1y, w: em_w, h: bh, action: HudAction::ToggleEraserMode });
        sx += em_w + 6.0;

        let tm_w = 104.0;
        fill_rounded_rect(pixmap, sx, r1y, tm_w, bh, 6.0, theme.surface);
        stroke_rounded_rect(pixmap, sx, r1y, tm_w, bh, 6.0, 1.0, theme.border);
        draw_hud_text(
            pixmap,
            &format!("THEME: {}", theme.mode.upper_label()),
            sx + 8.0,
            r1y + 7.0,
            11.0,
            theme.text,
        );
        hud_buttons.push(HudButton { x: sx, y: r1y, w: tm_w, h: bh, action: HudAction::CycleThemeMode });
        sx += tm_w + 6.0;

        let dot_w = 88.0;
        fill_rounded_rect(pixmap, sx, r1y, dot_w, bh, 6.0, theme.surface);
        stroke_rounded_rect(
            pixmap,
            sx,
            r1y,
            dot_w,
            bh,
            6.0,
            1.0,
            if show_cursor_dot { theme.accent } else { theme.border },
        );
        draw_hud_text(
            pixmap,
            if show_cursor_dot { "DOT: ON" } else { "DOT: OFF" },
            sx + 8.0,
            r1y + 7.0,
            11.0,
            if show_cursor_dot { theme.accent } else { theme.text_muted },
        );
        hud_buttons.push(HudButton { x: sx, y: r1y, w: dot_w, h: bh, action: HudAction::ToggleCursorDot });
        sx += dot_w + 6.0;

        let hud_w = 90.0;
        fill_rounded_rect(pixmap, sx, r1y, hud_w, bh, 6.0, theme.surface);
        stroke_rounded_rect(pixmap, sx, r1y, hud_w, bh, 6.0, 1.0, theme.border);
        draw_hud_text(
            pixmap,
            if hide_hud { "HUD: HIDE" } else { "HUD: SHOW" },
            sx + 8.0,
            r1y + 7.0,
            11.0,
            theme.text,
        );
        hud_buttons.push(HudButton { x: sx, y: r1y, w: hud_w, h: bh, action: HudAction::ToggleHud });
        sx += hud_w + 8.0;

        fill_rounded_rect(pixmap, sx, r1y, 22.0, bh, 6.0, theme.surface);
        draw_hud_text(pixmap, "-", sx + 8.0, r1y + 6.0, 13.0, theme.text);
        hud_buttons.push(HudButton { x: sx, y: r1y, w: 22.0, h: bh, action: HudAction::WidthDown });
        sx += 25.0;
        draw_hud_text(pixmap, &format!("{:.0}", brush_width), sx + 2.0, r1y + 7.0, 11.0, theme.text);
        sx += 20.0;
        fill_rounded_rect(pixmap, sx, r1y, 22.0, bh, 6.0, theme.surface);
        draw_hud_text(pixmap, "+", sx + 6.5, r1y + 6.0, 13.0, theme.text);
        hud_buttons.push(HudButton { x: sx, y: r1y, w: 22.0, h: bh, action: HudAction::WidthUp });

        // Row 2: App Accent Color (System Default vs Custom)
        let r_acc_y = sp_y + 72.0;
        draw_hud_text(pixmap, "APP COLOR:", sp_x + 14.0, r_acc_y + 6.0, 10.5, theme.text_muted);
        let mut ax = sp_x + 92.0;
        let sys_w = 68.0;
        fill_rounded_rect(
            pixmap,
            ax,
            r_acc_y,
            sys_w,
            24.0,
            6.0,
            if !has_custom_accent { theme.accent_soft } else { theme.surface },
        );
        stroke_rounded_rect(
            pixmap,
            ax,
            r_acc_y,
            sys_w,
            24.0,
            6.0,
            1.0,
            if !has_custom_accent { theme.accent } else { theme.border },
        );
        draw_hud_text(
            pixmap,
            "SYSTEM",
            ax + 10.0,
            r_acc_y + 6.0,
            10.5,
            if !has_custom_accent { theme.accent } else { theme.text },
        );
        hud_buttons.push(HudButton {
            x: ax,
            y: r_acc_y,
            w: sys_w,
            h: 24.0,
            action: HudAction::SetCustomAccent(None),
        });
        ax += sys_w + 10.0;

        let accent_presets: [Rgba; 6] = [
            [59, 130, 246, 255],  // Blue
            [233, 100, 58, 255],  // Orange
            [34, 197, 94, 255],   // Green
            [168, 85, 247, 255],  // Purple
            [239, 68, 68, 255],   // Red
            [6, 182, 212, 255],   // Cyan
        ];
        for &acol in &accent_presets {
            fill_circle(pixmap, ax + 10.0, r_acc_y + 12.0, 9.5, acol);
            if has_custom_accent && theme.accent == acol {
                stroke_circle(pixmap, ax + 10.0, r_acc_y + 12.0, 11.2, 1.8, theme.text);
            }
            hud_buttons.push(HudButton {
                x: ax,
                y: r_acc_y + 1.0,
                w: 22.0,
                h: 22.0,
                action: HudAction::SetCustomAccent(Some(acol)),
            });
            ax += 26.0;
        }
        let use_pick_w = 104.0;
        let use_pick_x = sp_x + sp_w - use_pick_w - 14.0;
        fill_rounded_rect(pixmap, use_pick_x, r_acc_y, use_pick_w, 24.0, 6.0, theme.surface);
        stroke_rounded_rect(pixmap, use_pick_x, r_acc_y, use_pick_w, 24.0, 6.0, 1.0, theme.border);
        draw_hud_text(pixmap, "SET FROM PICKER", use_pick_x + 8.0, r_acc_y + 6.0, 10.0, theme.text);
        hud_buttons.push(HudButton {
            x: use_pick_x,
            y: r_acc_y,
            w: use_pick_w,
            h: 24.0,
            action: HudAction::UsePickerAsAccent,
        });

        // Row 3: Photoshop-style 1:1 SV Color Picker + Hue Bar + Palette Presets
        let r2y = sp_y + 106.0;
        let sv_x = sp_x + 14.0;
        let sv_y = r2y;
        let sv_size = 112.0;
        let hue_x = sv_x + sv_size + 10.0;
        let hue_y = sv_y;
        let hue_w = 16.0;
        let hue_h = sv_size;
        *sv_rect = (sv_x, sv_y, sv_size, sv_size);
        *hue_rect = (hue_x, hue_y, hue_w, hue_h);

        draw_sv_box(pixmap, sv_x, sv_y, sv_size, picker_hsv.0);
        stroke_rounded_rect(pixmap, sv_x, sv_y, sv_size, sv_size, 3.0, 1.0, theme.border);
        let sel_x = sv_x + picker_hsv.1.clamp(0.0, 1.0) * sv_size;
        let sel_y = sv_y + (1.0 - picker_hsv.2.clamp(0.0, 1.0)) * sv_size;
        stroke_circle(pixmap, sel_x, sel_y, 5.5, 2.0, [0, 0, 0, 200]);
        stroke_circle(pixmap, sel_x, sel_y, 4.2, 1.6, [255, 255, 255, 255]);

        draw_hue_bar(pixmap, hue_x, hue_y, hue_w, hue_h);
        stroke_rounded_rect(pixmap, hue_x, hue_y, hue_w, hue_h, 3.0, 1.0, theme.border);
        let hue_ind_y = hue_y + (picker_hsv.0.clamp(0.0, 360.0) / 360.0) * hue_h;
        stroke_rounded_rect(pixmap, hue_x - 2.0, hue_ind_y - 2.0, hue_w + 4.0, 4.0, 2.0, 1.5, [255, 255, 255, 255]);

        let right_x = hue_x + hue_w + 18.0;
        draw_hud_text(
            pixmap,
            &format!("PALETTE SLOT {} COLOR:", selected_color_slot + 1),
            right_x,
            r2y + 2.0,
            10.5,
            theme.text_muted,
        );
        fill_rounded_rect(pixmap, right_x, r2y + 20.0, 56.0, 24.0, 6.0, active_color);
        stroke_rounded_rect(pixmap, right_x, r2y + 20.0, 56.0, 24.0, 6.0, 1.2, theme.border);
        draw_hud_text(
            pixmap,
            &rgba_to_hex(active_color),
            right_x + 64.0,
            r2y + 26.0,
            11.0,
            theme.text,
        );
        let rst_x = sp_x + sp_w - 72.0;
        fill_rounded_rect(pixmap, rst_x, r2y + 20.0, 58.0, 24.0, 6.0, theme.surface);
        draw_hud_text(pixmap, "RESET", rst_x + 10.0, r2y + 26.0, 11.0, theme.text);
        hud_buttons.push(HudButton {
            x: rst_x,
            y: r2y + 20.0,
            w: 58.0,
            h: 24.0,
            action: HudAction::ResetPalette,
        });

        let presets: [Rgba; 12] = [
            [233, 100, 58, 255],  // Orange
            [255, 82, 82, 255],   // Coral Red
            [239, 68, 68, 255],   // Red
            [236, 72, 153, 255],  // Pink
            [168, 85, 247, 255],  // Purple
            [99, 102, 241, 255],  // Indigo
            [59, 130, 246, 255],  // Blue
            [6, 182, 212, 255],   // Cyan
            [20, 184, 166, 255],  // Teal
            [34, 197, 94, 255],   // Green
            [250, 204, 21, 255],  // Yellow
            [255, 255, 255, 255], // White
        ];
        for (i, &pcol) in presets.iter().enumerate() {
            let col = i % 6;
            let row = i / 6;
            let px = right_x + (col as f32) * 32.0;
            let py = r2y + 56.0 + (row as f32) * 28.0;
            fill_circle(pixmap, px + 10.0, py + 10.0, 10.0, pcol);
            if pcol == active_color {
                stroke_circle(pixmap, px + 10.0, py + 10.0, 11.5, 1.8, theme.text);
            }
            hud_buttons.push(HudButton {
                x: px - 1.0,
                y: py - 1.0,
                w: 22.0,
                h: 22.0,
                action: HudAction::SetSlotColor(pcol),
            });
        }

        // Row 4: Customizable Shortcuts (NO brackets, bold key!)
        let r3y = sp_y + 232.0;
        draw_hud_text(
            pixmap,
            "SHORTCUTS (CLICK TO REBIND):",
            sp_x + 14.0,
            r3y,
            10.5,
            theme.text_muted,
        );
        let rst_sc_x = sp_x + sp_w - 72.0;
        fill_rounded_rect(pixmap, rst_sc_x, r3y - 4.0, 58.0, 19.0, 5.0, theme.surface);
        stroke_rounded_rect(pixmap, rst_sc_x, r3y - 4.0, 58.0, 19.0, 5.0, 1.0, theme.border);
        draw_hud_text(pixmap, "RESET", rst_sc_x + 10.0, r3y + 0.5, 10.0, theme.text);
        hud_buttons.push(HudButton {
            x: rst_sc_x,
            y: r3y - 4.0,
            w: 58.0,
            h: 19.0,
            action: HudAction::ResetShortcuts,
        });

        let binds: [(&str, &str, ShortcutAction); 16] = [
            ("Pass", &shortcuts.toggle_passthrough, ShortcutAction::TogglePassthrough),
            ("Dot", &shortcuts.toggle_cursor_dot, ShortcutAction::ToggleCursorDot),
            ("HUD", &shortcuts.toggle_hud, ShortcutAction::ToggleHud),
            ("Config", &shortcuts.open_settings, ShortcutAction::OpenSettings),
            ("Undo", &shortcuts.undo, ShortcutAction::Undo),
            ("Redo", &shortcuts.redo, ShortcutAction::Redo),
            ("Clear", &shortcuts.clear, ShortcutAction::Clear),
            ("Swap", &shortcuts.swap_colors, ShortcutAction::SwapColors),
            ("Pen", &shortcuts.tool_pen, ShortcutAction::ToolPen),
            ("High", &shortcuts.tool_highlighter, ShortcutAction::ToolHighlighter),
            ("Arrow", &shortcuts.tool_arrow, ShortcutAction::ToolArrow),
            ("Line", &shortcuts.tool_line, ShortcutAction::ToolLine),
            ("Rect", &shortcuts.tool_rect, ShortcutAction::ToolRect),
            ("Circle", &shortcuts.tool_circle, ShortcutAction::ToolCircle),
            ("Erase", &shortcuts.tool_eraser, ShortcutAction::ToolEraser),
            ("Quit", &shortcuts.quit, ShortcutAction::Quit),
        ];

        for (idx, (label, key_str, act)) in binds.iter().enumerate() {
            let col = idx % 4;
            let row = idx / 4;
            let bx = sp_x + 14.0 + (col as f32) * 135.0;
            let by = r3y + 18.0 + (row as f32) * 32.0;
            let bw = 128.0;
            let bh = 26.0;
            let is_rebinding = rebinding == Some(*act);

            fill_rounded_rect(
                pixmap,
                bx,
                by,
                bw,
                bh,
                6.0,
                if is_rebinding { theme.accent_soft } else { theme.surface },
            );
            stroke_rounded_rect(
                pixmap,
                bx,
                by,
                bw,
                bh,
                6.0,
                1.0,
                if is_rebinding { theme.accent } else { theme.border },
            );
            let prefix = format!("{label}: ");
            let prefix_w = hud_text_width(&prefix, 10.5);
            draw_hud_text(
                pixmap,
                &prefix,
                bx + 8.0,
                by + 7.0,
                10.5,
                if is_rebinding { theme.accent } else { theme.text_muted },
            );
            let key_display = if is_rebinding { "..." } else { *key_str };
            draw_hud_text_bold(
                pixmap,
                key_display,
                bx + 8.0 + prefix_w,
                by + 7.0,
                10.5,
                if is_rebinding { theme.accent } else { theme.text },
            );
            hud_buttons.push(HudButton {
                x: bx,
                y: by,
                w: bw,
                h: bh,
                action: HudAction::StartRebind(*act),
            });
        }

        if hide_hud {
            *hud_rect = (sp_x as i32, sp_y as i32, sp_w as i32, sp_h as i32);
        } else {
            let x0 = (pill_x.min(sp_x)) as i32;
            let y0 = pill_y as i32;
            let x1 = ((pill_x + pill_w).max(sp_x + sp_w)) as i32;
            let y1 = (sp_y + sp_h) as i32;
            *hud_rect = (x0, y0, x1 - x0, y1 - y0);
        }
    } else {
        *hud_rect = (pill_x as i32, pill_y as i32, pill_w as i32, pill_h as i32);
    }

    if let Some((hx, hy)) = hover_pos {
        if let Some(btn) = hud_buttons.iter().find(|b| b.contains(hx, hy)) {
            let is_circle = (btn.w - 22.0).abs() < 0.5 && (btn.h - 22.0).abs() < 0.5;
            if pointer_down {
                let press_fill = [theme.accent[0], theme.accent[1], theme.accent[2], 78];
                if is_circle {
                    fill_circle(pixmap, btn.x + btn.w * 0.5, btn.y + btn.h * 0.5, 11.5, press_fill);
                    stroke_circle(pixmap, btn.x + btn.w * 0.5, btn.y + btn.h * 0.5, 12.0, 2.0, theme.accent);
                } else {
                    fill_rounded_rect(pixmap, btn.x, btn.y, btn.w, btn.h, 6.0, press_fill);
                    stroke_rounded_rect(pixmap, btn.x, btn.y, btn.w, btn.h, 6.0, 1.8, theme.accent);
                }
            } else {
                let hover_fill = if theme.is_dark {
                    [255, 255, 255, 26]
                } else {
                    [0, 0, 0, 18]
                };
                if is_circle {
                    stroke_circle(pixmap, btn.x + btn.w * 0.5, btn.y + btn.h * 0.5, 11.5, 1.6, theme.text);
                } else {
                    fill_rounded_rect(pixmap, btn.x, btn.y, btn.w, btn.h, 6.0, hover_fill);
                    stroke_rounded_rect(pixmap, btn.x, btn.y, btn.w, btn.h, 6.0, 1.2, theme.accent);
                }
            }

            if !hide_hud && !settings_open {
                if let Some(tip) = tooltip_for_action(btn.action, shortcuts) {
                    let tip_w = (tip.chars().count() as f32 * 6.4 + 16.0).max(52.0);
                    let tip_h = 22.0_f32;
                    let tip_x = (btn.x + btn.w * 0.5 - tip_w * 0.5)
                        .clamp(8.0, (width as f32 - tip_w - 8.0).max(8.0));
                    let tip_y = btn.y + btn.h + 8.0;
                    fill_rounded_rect(pixmap, tip_x, tip_y, tip_w, tip_h, 6.0, theme.bg);
                    stroke_rounded_rect(pixmap, tip_x, tip_y, tip_w, tip_h, 6.0, 1.0, theme.border);
                    draw_hud_text(pixmap, &tip, tip_x + 8.0, tip_y + 6.0, 10.5, theme.text);
                }
            }
        }
    }
}

pub(crate) fn tooltip_for_action(
    action: HudAction,
    shortcuts: &crate::config::ShortcutConfig,
) -> Option<String> {
    match action {
        HudAction::ToggleMode => Some(format!("Draw / Pass ({})", shortcuts.toggle_passthrough)),
        HudAction::SelectTool(Tool::Pen) => Some(format!("Pen ({})", shortcuts.tool_pen)),
        HudAction::SelectTool(Tool::Highlighter) => {
            Some(format!("Highlighter ({})", shortcuts.tool_highlighter))
        }
        HudAction::SelectTool(Tool::Arrow) => Some(format!("Arrow ({})", shortcuts.tool_arrow)),
        HudAction::SelectTool(Tool::Line) => Some(format!("Line ({})", shortcuts.tool_line)),
        HudAction::SelectTool(Tool::Rect) => Some(format!("Rectangle ({})", shortcuts.tool_rect)),
        HudAction::SelectTool(Tool::Circle) => Some(format!("Circle ({})", shortcuts.tool_circle)),
        HudAction::SelectTool(Tool::Eraser) => Some(format!("Eraser ({})", shortcuts.tool_eraser)),
        HudAction::SelectColor(idx) => Some(format!("Color {}", idx + 1)),
        HudAction::Undo => Some(format!("Undo ({})", shortcuts.undo)),
        HudAction::Clear => Some(format!("Clear ({})", shortcuts.clear)),
        HudAction::ToggleSettings => Some(format!("Settings ({})", shortcuts.open_settings)),
        HudAction::Quit => Some(format!("Quit ({})", shortcuts.quit)),
        _ => None,
    }
}

fn stroke_line(
    pixmap: &mut PixmapMut<'_>,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    width: f32,
    rgba: Rgba,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    pb.line_to(x1, y1);
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
        let stroke = tiny_skia::Stroke {
            width,
            line_cap: tiny_skia::LineCap::Round,
            line_join: tiny_skia::LineJoin::Round,
            ..tiny_skia::Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_tool_icon(
    pixmap: &mut PixmapMut<'_>,
    tool: Tool,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rgba: Rgba,
) {
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    match tool {
        Tool::Pen => {
            // Angled pencil + nib
            stroke_line(pixmap, cx - 5.0, cy + 5.0, cx + 4.0, cy - 4.0, 2.2, rgba);
            stroke_line(pixmap, cx - 6.0, cy + 6.0, cx - 4.0, cy + 4.0, 1.4, rgba);
        }
        Tool::Highlighter => {
            // Broad tilted marker + highlight bar
            stroke_line(pixmap, cx - 3.5, cy + 2.5, cx + 4.0, cy - 5.0, 3.6, rgba);
            stroke_line(pixmap, cx - 6.0, cy + 6.0, cx + 5.0, cy + 6.0, 1.8, rgba);
        }
        Tool::Arrow => {
            // Diagonal arrow
            stroke_line(pixmap, cx - 5.5, cy + 5.5, cx + 5.0, cy - 5.0, 1.8, rgba);
            stroke_line(pixmap, cx + 0.5, cy - 5.0, cx + 5.0, cy - 5.0, 1.8, rgba);
            stroke_line(pixmap, cx + 5.0, cy - 0.5, cx + 5.0, cy - 5.0, 1.8, rgba);
        }
        Tool::Line => {
            // Diagonal line with endpoints
            stroke_line(pixmap, cx - 5.5, cy + 5.5, cx + 5.5, cy - 5.5, 1.8, rgba);
            fill_circle(pixmap, cx - 5.5, cy + 5.5, 1.8, rgba);
            fill_circle(pixmap, cx + 5.5, cy - 5.5, 1.8, rgba);
        }
        Tool::Rect => {
            stroke_rounded_rect(pixmap, cx - 6.0, cy - 5.0, 12.0, 10.0, 1.5, 1.7, rgba);
        }
        Tool::Circle => {
            stroke_circle(pixmap, cx, cy, 5.5, 1.7, rgba);
        }
        Tool::Eraser => {
            // Classic tilted eraser block
            let mut pb = PathBuilder::new();
            pb.move_to(cx - 5.5, cy + 2.0);
            pb.line_to(cx + 1.0, cy - 5.0);
            pb.line_to(cx + 6.0, cy - 0.5);
            pb.line_to(cx - 0.5, cy + 6.0);
            pb.close();
            if let Some(path) = pb.finish() {
                let mut paint = Paint::default();
                paint.anti_alias = true;
                paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
                let stroke = tiny_skia::Stroke {
                    width: 1.6,
                    line_join: tiny_skia::LineJoin::Round,
                    ..tiny_skia::Stroke::default()
                };
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
            stroke_line(pixmap, cx - 2.5, cy - 1.0, cx + 2.5, cy + 3.0, 1.4, rgba);
            stroke_line(pixmap, cx - 0.5, cy + 6.0, cx + 5.5, cy + 6.0, 1.5, rgba);
        }
    }
}

fn draw_undo_icon(pixmap: &mut PixmapMut<'_>, x: f32, y: f32, w: f32, h: f32, rgba: Rgba) {
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 5.5, cy - 1.5);
    pb.line_to(cx + 1.5, cy - 1.5);
    pb.quad_to(cx + 6.0, cy - 1.5, cx + 6.0, cy + 2.5);
    pb.quad_to(cx + 6.0, cy + 5.5, cx + 1.0, cy + 5.5);
    pb.line_to(cx - 3.0, cy + 5.5);
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
        let stroke = tiny_skia::Stroke {
            width: 1.7,
            line_cap: tiny_skia::LineCap::Round,
            ..tiny_skia::Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
    stroke_line(pixmap, cx - 5.5, cy - 1.5, cx - 2.5, cy - 4.5, 1.7, rgba);
    stroke_line(pixmap, cx - 5.5, cy - 1.5, cx - 2.5, cy + 1.5, 1.7, rgba);
}

fn draw_clear_icon(pixmap: &mut PixmapMut<'_>, x: f32, y: f32, w: f32, h: f32, rgba: Rgba) {
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    // Trash bin icon
    stroke_line(pixmap, cx - 5.5, cy - 4.0, cx + 5.5, cy - 4.0, 1.6, rgba);
    stroke_line(pixmap, cx - 2.0, cy - 6.0, cx + 2.0, cy - 6.0, 1.6, rgba);
    stroke_rounded_rect(pixmap, cx - 4.2, cy - 3.5, 8.4, 9.5, 1.2, 1.5, rgba);
    stroke_line(pixmap, cx - 1.5, cy - 1.0, cx - 1.5, cy + 3.5, 1.3, rgba);
    stroke_line(pixmap, cx + 1.5, cy - 1.0, cx + 1.5, cy + 3.5, 1.3, rgba);
}

fn draw_gear_icon(pixmap: &mut PixmapMut<'_>, x: f32, y: f32, w: f32, h: f32, rgba: Rgba) {
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    stroke_circle(pixmap, cx, cy, 4.0, 1.8, rgba);
    for i in 0..6 {
        let ang = (i as f32) * std::f32::consts::PI / 3.0;
        let x0 = cx + 4.5 * ang.cos();
        let y0 = cy + 4.5 * ang.sin();
        let x1 = cx + 6.5 * ang.cos();
        let y1 = cy + 6.5 * ang.sin();
        stroke_line(pixmap, x0, y0, x1, y1, 1.8, rgba);
    }
}

fn draw_close_icon(pixmap: &mut PixmapMut<'_>, x: f32, y: f32, w: f32, h: f32, rgba: Rgba) {
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    stroke_line(pixmap, cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, 1.9, rgba);
    stroke_line(pixmap, cx + 4.5, cy - 4.5, cx - 4.5, cy + 4.5, 1.9, rgba);
}

fn fill_rounded_rect(
    pixmap: &mut PixmapMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    rgba: Rgba,
) {
    if let Some(path) = rounded_rect_path(x, y, w, h, r) {
        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
        pixmap.fill_path(
            &path,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn stroke_rounded_rect(
    pixmap: &mut PixmapMut<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    width: f32,
    rgba: Rgba,
) {
    if let Some(path) = rounded_rect_path(x, y, w, h, r) {
        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
        let stroke = tiny_skia::Stroke {
            width,
            ..tiny_skia::Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w * 0.5).min(h * 0.5);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish()
}

fn fill_circle(pixmap: &mut PixmapMut<'_>, cx: f32, cy: f32, r: f32, rgba: Rgba) {
    if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
        pixmap.fill_path(
            &path,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn stroke_circle(pixmap: &mut PixmapMut<'_>, cx: f32, cy: f32, r: f32, width: f32, rgba: Rgba) {
    if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
        let stroke = tiny_skia::Stroke {
            width,
            ..tiny_skia::Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn load_hud_font() -> Option<&'static fontdue::Font> {
    static FONT: OnceLock<Option<fontdue::Font>> = OnceLock::new();
    FONT.get_or_init(|| {
        let mut candidates = Vec::new();
        for pattern in ["sans:weight=bold", "sans", "monospace"] {
            if let Ok(out) = std::process::Command::new("fc-match")
                .args(["-f", "%{file}", pattern])
                .output()
            {
                if out.status.success() {
                    let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !p.is_empty() {
                        candidates.push(p);
                    }
                }
            }
        }
        candidates.extend([
            "/usr/share/fonts/google-noto/NotoSans-Bold.ttf".to_string(),
            "/usr/share/fonts/noto/NotoSans-Bold.ttf".to_string(),
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf".to_string(),
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf".to_string(),
            "/usr/share/fonts/liberation-sans/LiberationSans-Bold.ttf".to_string(),
        ]);

        // Also scan user & system font directories for any .ttf/.otf/.ttc fallback
        let mut search_dirs = vec![std::path::PathBuf::from("/usr/share/fonts")];
        if let Ok(home) = std::env::var("HOME") {
            search_dirs.push(std::path::PathBuf::from(home).join(".local/share/fonts"));
        }
        for path in &candidates {
            if let Ok(bytes) = std::fs::read(path) {
                if let Ok(font) =
                    fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default())
                {
                    return Some(font);
                }
            }
        }
        for dir in search_dirs {
            if let Some(font) = find_first_font_in_dir(&dir, 3) {
                return Some(font);
            }
        }
        None
    })
    .as_ref()
}

fn find_first_font_in_dir(dir: &std::path::Path, depth: u8) -> Option<fontdue::Font> {
    if depth == 0 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(f) = find_first_font_in_dir(&p, depth - 1) {
                return Some(f);
            }
        } else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
            if matches!(ext.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc") {
                if let Ok(bytes) = std::fs::read(&p) {
                    if let Ok(font) =
                        fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default())
                    {
                        return Some(font);
                    }
                }
            }
        }
    }
    None
}

/// Smooth anti-aliased TrueType HUD text renderer (with 3x5 fallback if no system font exists).
pub(crate) fn draw_hud_text(
    pixmap: &mut PixmapMut<'_>,
    text: &str,
    x: f32,
    y: f32,
    px_size: f32,
    rgba: Rgba,
) {
    let Some(font) = load_hud_font() else {
        draw_tiny_text(pixmap, text, x, y + 2.0, (px_size / 7.5).max(1.2), rgba);
        return;
    };

    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let baseline = y + px_size * 0.85;
    let mut pen_x = x;

    for ch in text.chars() {
        let (metrics, bitmap) = font.rasterize(ch, px_size);
        let gx = pen_x.round() as i32 + metrics.xmin;
        let gy = baseline.round() as i32 - metrics.height as i32 - metrics.ymin;

        for row in 0..metrics.height {
            let py = gy + row as i32;
            if py < 0 || py >= ph {
                continue;
            }
            for col in 0..metrics.width {
                let px = gx + col as i32;
                if px < 0 || px >= pw {
                    continue;
                }
                let cov = bitmap[row * metrics.width + col];
                if cov == 0 {
                    continue;
                }
                let src_a = (cov as u32 * rgba[3] as u32) / 255;
                if src_a == 0 {
                    continue;
                }
                let inv_a = 255 - src_a;
                let idx = ((py * pw + px) * 4) as usize;
                // Premultiplied RGBA over-blend
                data[idx] = (((rgba[0] as u32 * src_a) / 255) + ((data[idx] as u32 * inv_a) / 255)).min(255) as u8;
                data[idx + 1] = (((rgba[1] as u32 * src_a) / 255) + ((data[idx + 1] as u32 * inv_a) / 255)).min(255) as u8;
                data[idx + 2] = (((rgba[2] as u32 * src_a) / 255) + ((data[idx + 2] as u32 * inv_a) / 255)).min(255) as u8;
                data[idx + 3] = (src_a + ((data[idx + 3] as u32 * inv_a) / 255)).min(255) as u8;
            }
        }
        pen_x += metrics.advance_width;
    }
}

/// Minimal crisp 3x5 bitmap font fallback for HUD labels.
pub(crate) fn draw_hud_text_bold(
    pixmap: &mut PixmapMut<'_>,
    text: &str,
    x: f32,
    y: f32,
    px_size: f32,
    rgba: Rgba,
) {
    draw_hud_text(pixmap, text, x, y, px_size, rgba);
    draw_hud_text(pixmap, text, x + 0.65, y, px_size, rgba);
}

pub(crate) fn hud_text_width(text: &str, px_size: f32) -> f32 {
    if let Some(font) = load_hud_font() {
        text.chars()
            .map(|ch| font.metrics(ch, px_size).advance_width)
            .sum()
    } else {
        let scale = (px_size / 7.5).max(1.2);
        text.chars().count() as f32 * 4.0 * scale
    }
}

pub(crate) fn hsv_to_rgba(h: f32, s: f32, v: f32) -> Rgba {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [
        ((r1 + m) * 255.0).round() as u8,
        ((g1 + m) * 255.0).round() as u8,
        ((b1 + m) * 255.0).round() as u8,
        255,
    ]
}

pub(crate) fn rgba_to_hsv(rgba: Rgba) -> (f32, f32, f32) {
    let r = rgba[0] as f32 / 255.0;
    let g = rgba[1] as f32 / 255.0;
    let b = rgba[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d < 1e-5 {
        0.0
    } else if (max - r).abs() < 1e-5 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-5 {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max < 1e-5 { 0.0 } else { d / max };
    (h, s, max)
}

fn draw_sv_box(pixmap: &mut PixmapMut<'_>, x: f32, y: f32, size: f32, hue: f32) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let x0 = (x.floor() as i32).max(0);
    let y0 = (y.floor() as i32).max(0);
    let x1 = ((x + size).ceil() as i32).min(pw);
    let y1 = ((y + size).ceil() as i32).min(ph);
    for py in y0..y1 {
        let v = (1.0 - (py as f32 - y) / size).clamp(0.0, 1.0);
        for px in x0..x1 {
            let s = ((px as f32 - x) / size).clamp(0.0, 1.0);
            let [r, g, b, _] = hsv_to_rgba(hue, s, v);
            let idx = ((py * pw + px) * 4) as usize;
            data[idx] = r;
            data[idx + 1] = g;
            data[idx + 2] = b;
            data[idx + 3] = 255;
        }
    }
}

fn draw_hue_bar(pixmap: &mut PixmapMut<'_>, x: f32, y: f32, w: f32, h: f32) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let x0 = (x.floor() as i32).max(0);
    let y0 = (y.floor() as i32).max(0);
    let x1 = ((x + w).ceil() as i32).min(pw);
    let y1 = ((y + h).ceil() as i32).min(ph);
    for py in y0..y1 {
        let hue = (((py as f32 - y) / h).clamp(0.0, 1.0)) * 360.0;
        let [r, g, b, _] = hsv_to_rgba(hue, 1.0, 1.0);
        for px in x0..x1 {
            let idx = ((py * pw + px) * 4) as usize;
            data[idx] = r;
            data[idx + 1] = g;
            data[idx + 2] = b;
            data[idx + 3] = 255;
        }
    }
}

fn draw_tiny_text(
    pixmap: &mut PixmapMut<'_>,
    text: &str,
    mut x: f32,
    y: f32,
    scale: f32,
    rgba: Rgba,
) {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
    for ch in text.chars() {
        let glyph = glyph_3x5(ch);
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..3 {
                if (bits >> (2 - col)) & 1 == 1 {
                    if let Some(rect) = Rect::from_xywh(
                        x + col as f32 * scale,
                        y + row as f32 * scale,
                        scale,
                        scale,
                    ) {
                        pixmap.fill_rect(rect, &paint, Transform::identity(), None);
                    }
                }
            }
        }
        x += 4.0 * scale;
    }
}

fn glyph_3x5(c: char) -> [u8; 5] {
    match c.to_ascii_uppercase() {
        'A' => [0b010, 0b101, 0b111, 0b101, 0b101],
        'B' => [0b110, 0b101, 0b110, 0b101, 0b110],
        'C' => [0b011, 0b100, 0b100, 0b100, 0b011],
        'D' => [0b110, 0b101, 0b101, 0b101, 0b110],
        'E' => [0b111, 0b100, 0b110, 0b100, 0b111],
        'G' => [0b011, 0b100, 0b101, 0b101, 0b011],
        'H' => [0b101, 0b101, 0b111, 0b101, 0b101],
        'I' => [0b111, 0b010, 0b010, 0b010, 0b111],
        'K' => [0b101, 0b101, 0b110, 0b101, 0b101],
        'L' => [0b100, 0b100, 0b100, 0b100, 0b111],
        'N' => [0b101, 0b111, 0b111, 0b101, 0b101],
        'O' => [0b010, 0b101, 0b101, 0b101, 0b010],
        'P' => [0b110, 0b101, 0b110, 0b100, 0b100],
        'R' => [0b110, 0b101, 0b110, 0b101, 0b101],
        'S' => [0b011, 0b100, 0b010, 0b001, 0b110],
        'T' => [0b111, 0b010, 0b010, 0b010, 0b010],
        'U' => [0b101, 0b101, 0b101, 0b101, 0b111],
        'W' => [0b101, 0b101, 0b111, 0b111, 0b101],
        'X' => [0b101, 0b101, 0b010, 0b101, 0b101],
        ':' => [0b000, 0b010, 0b000, 0b010, 0b000],
        '+' => [0b000, 0b010, 0b111, 0b010, 0b000],
        '-' => [0b000, 0b000, 0b111, 0b000, 0b000],
        '0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b001, 0b010, 0b010],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        _ => [0; 5],
    }
}

impl CompositorHandler for LosaApp {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_factor: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        self.frame_pending = false;
        if self.needs_redraw {
            self.draw(qh);
            self.needs_redraw = false;
        }
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for LosaApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: wl_output::WlOutput) {}
    fn update_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: wl_output::WlOutput) {}
}

impl LayerShellHandler for LosaApp {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _layer: &LayerSurface) {
        self.exit = true;
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        if configure.new_size.0 > 0 {
            self.width = configure.new_size.0;
        }
        if configure.new_size.1 > 0 {
            self.height = configure.new_size.1;
        }
        self.configured = true;
        self.update_input_region();
        if !self.passthrough {
            self.layer_surface
                .set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        }
        self.committed_dirty = true;
        self.needs_redraw = true;
        self.draw(qh);
        self.needs_redraw = false;
    }
}

impl SeatHandler for LosaApp {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if let Some(tm) = &self.tablet_manager {
            let ts = tm.get_tablet_seat(&seat, qh, ());
            self.tablet_seats.push(ts);
        }
    }

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && self.pointer.is_none() {
            let surface = self.compositor_state.create_surface(qh);
            if let Ok(p) = self.seat_state.get_pointer_with_theme(
                qh,
                &seat,
                self.shm.wl_shm(),
                surface,
                ThemeSpec::System,
            ) {
                self.pointer = Some(p);
            }
        }
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            if let Ok(k) = self.seat_state.get_keyboard(qh, &seat, None) {
                self.keyboard = Some(k);
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer {
            if let Some(p) = self.pointer.take() {
                p.pointer().release();
            }
        }
        if capability == Capability::Keyboard {
            if let Some(k) = self.keyboard.take() {
                k.release();
            }
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}
}

impl PointerHandler for LosaApp {
    fn pointer_frame(
        &mut self,
        conn: &Connection,
        qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            if &event.surface != self.layer_surface.wl_surface() {
                continue;
            }
            let (x, y) = (event.position.0 as f32, event.position.1 as f32);
            self.pointer_pos = (x, y);

            match event.kind {
                PointerEventKind::Enter { serial } => {
                    self.last_pointer_serial = serial;
                    self.pointer_inside = true;
                    self.update_cursor(conn);
                    self.cursor_dirty = false;
                    if !self.passthrough && !self.keyboard_focused {
                        self.layer_surface
                            .set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
                        self.layer_surface.commit();
                    }
                }
                PointerEventKind::Leave { .. } => {
                    self.pointer_inside = false;
                    self.erasing_instant = false;
                    if !self.eraser_trail.is_empty() {
                        self.eraser_trail.clear();
                        self.needs_redraw = true;
                    }
                    if self.canvas.end_stroke() {
                        self.committed_dirty = true;
                        self.needs_redraw = true;
                    }
                }
                PointerEventKind::Motion { .. } => {
                    self.pointer_inside = true;
                    if let Some(drag) = self.picker_drag {
                        self.apply_picker_at(x, y, drag);
                        continue;
                    }
                    let new_idx = self.hud_buttons.iter().position(|b| b.contains(x, y));
                    if new_idx != self.hover_btn_idx {
                        self.hover_btn_idx = new_idx;
                        self.committed_dirty = true;
                        self.needs_redraw = true;
                    }
                    if !self.passthrough {
                        if self.canvas.tool == Tool::Eraser {
                            self.eraser_trail.push_back((x, y, Instant::now()));
                            if self.eraser_trail.len() > 20 {
                                self.eraser_trail.pop_front();
                            }
                            self.needs_redraw = true;
                        }
                        if self.erasing_instant {
                            if self.canvas.erase_at(x, y) {
                                self.committed_dirty = true;
                            }
                            self.needs_redraw = true;
                        } else if self.canvas.active.is_some() {
                            self.canvas.extend_stroke(x, y);
                            self.needs_redraw = true;
                        }
                    }
                }
                PointerEventKind::Press { button, .. } => {
                    self.pointer_inside = true;
                    if !self.passthrough && !self.keyboard_focused {
                        self.layer_surface
                            .set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
                        self.layer_surface.commit();
                    }
                    if button == BTN_LEFT || button == BTN_TOUCH {
                        if let Some(idx) = self.hud_buttons.iter().position(|b| b.contains(x, y)) {
                            self.pressed_btn_idx = Some(idx);
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                        if self.handle_hud_click(x, y, qh) {
                            continue;
                        }
                        if !self.passthrough {
                            if self.canvas.tool == Tool::Eraser
                                && self.canvas.eraser_mode == EraserMode::Instant
                            {
                                self.erasing_instant = true;
                                if self.canvas.erase_at(x, y) {
                                    self.committed_dirty = true;
                                    self.needs_redraw = true;
                                }
                            } else {
                                self.canvas.begin_stroke(x, y);
                                self.needs_redraw = true;
                            }
                        }
                    } else if button != BTN_LEFT && button != BTN_TOUCH {
                        if let Some(btn_name) = mouse_button_to_name(button) {
                            let full = with_modifiers_prefix(&btn_name, self.modifiers);
                            if let Some(target) = self.rebinding {
                                self.finish_rebind(target, full);
                                continue;
                            }
                            if self.apply_shortcut_name(&full, qh) {
                                continue;
                            }
                        }
                        if button == BTN_RIGHT {
                            if self.canvas.undo() {
                                self.committed_dirty = true;
                                self.needs_redraw = true;
                            }
                        }
                    }
                }
                PointerEventKind::Release { button, .. } => {
                    if button == BTN_LEFT || button == BTN_TOUCH {
                        if self.pressed_btn_idx.take().is_some() {
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                        self.picker_drag = None;
                        self.erasing_instant = false;
                        if self.canvas.end_stroke() {
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                    }
                }
                PointerEventKind::Axis { vertical, .. } => {
                    if !self.passthrough && vertical.discrete != 0 {
                        let delta = if vertical.discrete < 0 { 1.0 } else { -1.0 };
                        self.canvas.width = (self.canvas.width + delta).clamp(1.0, 32.0);
                        self.cursor_dirty = true;
                        self.needs_redraw = true;
                    }
                }
            }
        }
    }
}

impl KeyboardHandler for LosaApp {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
        _raw: &[u32],
        _keysyms: &[Keysym],
    ) {
        self.keyboard_focused = true;
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
        self.keyboard_focused = false;
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        if let Some(target_action) = self.rebinding {
            if event.keysym == Keysym::Escape || event.raw_code == 1 {
                self.rebinding = None;
                self.sync_keyboard_interactivity();
                self.committed_dirty = true;
                self.needs_redraw = true;
                return;
            }
            if is_modifier_key(&event) {
                return;
            }
            if let Some(key_name) = format_shortcut_event(&event, self.modifiers) {
                self.finish_rebind(target_action, key_name);
            }
            return;
        }

        if let Some(name) = format_shortcut_event(&event, self.modifiers) {
            let plain_escape = (event.keysym == Keysym::Escape || event.raw_code == 1)
                && !self.modifiers.ctrl
                && !self.modifiers.alt
                && !self.modifiers.shift
                && !self.modifiers.logo;
            if plain_escape {
                self.set_passthrough(!self.passthrough, qh);
                return;
            }
            if self.apply_shortcut_name(&name, qh) {
                return;
            }
        }

        match event.keysym {
            Keysym::bracketleft | Keysym::minus => {
                self.canvas.width = (self.canvas.width - 1.0).clamp(1.0, 32.0);
                self.cursor_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::bracketright | Keysym::equal | Keysym::plus => {
                self.canvas.width = (self.canvas.width + 1.0).clamp(1.0, 32.0);
                self.cursor_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::z if self.modifiers.ctrl => {
                if self.canvas.undo() {
                    self.committed_dirty = true;
                    self.needs_redraw = true;
                }
            }
            Keysym::y if self.modifiers.ctrl => {
                if self.canvas.redo() {
                    self.committed_dirty = true;
                    self.needs_redraw = true;
                }
            }
            Keysym::Delete => {
                if self.canvas.clear() {
                    self.committed_dirty = true;
                    self.needs_redraw = true;
                }
            }
            _ => {}
        }
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        _event: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        modifiers: Modifiers,
        _layout: u32,
    ) {
        self.modifiers = modifiers;
    }
}

impl ShmHandler for LosaApp {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

fn is_modifier_keysym(sym: Keysym) -> bool {
    matches!(
        sym,
        Keysym::Shift_L
            | Keysym::Shift_R
            | Keysym::Control_L
            | Keysym::Control_R
            | Keysym::Alt_L
            | Keysym::Alt_R
            | Keysym::Meta_L
            | Keysym::Meta_R
            | Keysym::Super_L
            | Keysym::Super_R
            | Keysym::Caps_Lock
            | Keysym::Num_Lock
    )
}

fn is_modifier_key(event: &KeyEvent) -> bool {
    is_modifier_keysym(event.keysym)
        || matches!(event.raw_code, 29 | 42 | 54 | 56 | 58 | 69 | 97 | 100 | 125 | 126)
}

fn raw_code_to_name(raw_code: u32) -> Option<String> {
    let s = match raw_code {
        2 => "1",
        3 => "2",
        4 => "3",
        5 => "4",
        6 => "5",
        7 => "6",
        8 => "7",
        9 => "8",
        10 => "9",
        11 => "0",
        14 => "BackSpace",
        15 => "Tab",
        16 => "q",
        17 => "w",
        18 => "e",
        19 => "r",
        20 => "t",
        21 => "y",
        22 => "u",
        23 => "i",
        24 => "o",
        25 => "p",
        28 => "Enter",
        30 => "a",
        31 => "s",
        32 => "d",
        33 => "f",
        34 => "g",
        35 => "h",
        36 => "j",
        37 => "k",
        38 => "l",
        44 => "z",
        45 => "x",
        46 => "c",
        47 => "v",
        48 => "b",
        49 => "n",
        50 => "m",
        51 => ",",
        52 => ".",
        53 => "/",
        57 => "Space",
        59 => "F1",
        60 => "F2",
        61 => "F3",
        62 => "F4",
        63 => "F5",
        64 => "F6",
        65 => "F7",
        66 => "F8",
        67 => "F9",
        68 => "F10",
        87 => "F11",
        88 => "F12",
        103 => "Up",
        105 => "Left",
        106 => "Right",
        108 => "Down",
        111 => "Delete",
        _ => return None,
    };
    Some(s.to_string())
}

fn with_modifiers_prefix(base: &str, mods: Modifiers) -> String {
    let mut out = String::new();
    if mods.ctrl {
        out.push_str("Ctrl+");
    }
    if mods.alt {
        out.push_str("Alt+");
    }
    if mods.logo {
        out.push_str("Super+");
    }
    if mods.shift && (mods.ctrl || mods.alt || mods.logo || base.len() > 1) {
        out.push_str("Shift+");
    }
    out.push_str(base);
    out
}

fn mouse_button_to_name(button: u32) -> Option<String> {
    match button {
        0x110 | 0x14a => None, // Left click / pen tip reserved for drawing & UI
        0x111 => Some("MouseRight".into()),
        0x112 => Some("MouseMiddle".into()),
        0x113 => Some("MouseSide".into()),
        0x114 => Some("MouseExtra".into()),
        0x115 => Some("MouseForward".into()),
        0x116 => Some("MouseBack".into()),
        0x117 => Some("MouseTask".into()),
        0x118..=0x11f => Some(format!("Mouse{}", button - 0x110)),
        0x14b => Some("PenBtn1".into()),
        0x14c => Some("PenBtn2".into()),
        0x14d => Some("PenBtn3".into()),
        _ if button > 0x110 => Some(format!("Btn{button:#x}")),
        _ => None,
    }
}

fn tablet_button_to_name(button: u32) -> Option<String> {
    match button {
        0x14a => None, // Pen tip uses Down/Up
        0x110 => Some("PenLeft".into()),
        0x111 => Some("PenRight".into()),
        0x112 => Some("PenMiddle".into()),
        0x14b => Some("PenBtn1".into()),
        0x14c => Some("PenBtn2".into()),
        0x14d => Some("PenBtn3".into()),
        _ => Some(format!("PenBtn{button:#x}")),
    }
}

fn format_shortcut_event(event: &KeyEvent, mods: Modifiers) -> Option<String> {
    let base = raw_code_to_name(event.raw_code)
        .or_else(|| keysym_to_name(event.keysym))
        .unwrap_or_else(|| format!("Key{}", event.raw_code));
    Some(with_modifiers_prefix(&base, mods))
}

fn format_shortcut(sym: Keysym, mods: Modifiers) -> Option<String> {
    let base = keysym_to_name(sym)?;
    let mut out = String::new();
    if mods.ctrl {
        out.push_str("Ctrl+");
    }
    if mods.alt {
        out.push_str("Alt+");
    }
    if mods.logo {
        out.push_str("Super+");
    }
    if mods.shift && (mods.ctrl || mods.alt || mods.logo || base.len() > 1) {
        out.push_str("Shift+");
    }
    out.push_str(&base);
    Some(out)
}

fn keysym_to_name(sym: Keysym) -> Option<String> {
    if sym == Keysym::Tab || sym == Keysym::ISO_Left_Tab {
        return Some("Tab".into());
    }
    if sym == Keysym::space {
        return Some("Space".into());
    }
    if sym == Keysym::Return {
        return Some("Enter".into());
    }
    if sym == Keysym::BackSpace {
        return Some("BackSpace".into());
    }
    if sym == Keysym::Delete {
        return Some("Delete".into());
    }
    if sym == Keysym::Left {
        return Some("Left".into());
    }
    if sym == Keysym::Right {
        return Some("Right".into());
    }
    if sym == Keysym::Up {
        return Some("Up".into());
    }
    if sym == Keysym::Down {
        return Some("Down".into());
    }
    let raw = u32::from(sym);
    if (0x61..=0x7a).contains(&raw) {
        return Some((raw as u8 as char).to_string());
    }
    if (0x41..=0x5a).contains(&raw) {
        return Some(((raw as u8 as char).to_ascii_lowercase()).to_string());
    }
    if (0x30..=0x39).contains(&raw) {
        return Some((raw as u8 as char).to_string());
    }
    if (u32::from(Keysym::F1)..=u32::from(Keysym::F12)).contains(&raw) {
        let n = raw - u32::from(Keysym::F1) + 1;
        return Some(format!("F{n}"));
    }
    if let Some(ch) = sym.key_char() {
        if !ch.is_control() && !ch.is_whitespace() {
            return Some(ch.to_string());
        }
    }
    None
}

impl ProvidesRegistryState for LosaApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(LosaApp);
delegate_output!(LosaApp);
delegate_shm!(LosaApp);
delegate_seat!(LosaApp);
delegate_keyboard!(LosaApp);
delegate_pointer!(LosaApp);
delegate_layer!(LosaApp);
delegate_registry!(LosaApp);

impl Dispatch<ZwpTabletManagerV2, ()> for LosaApp {
    fn event(
        _state: &mut Self,
        _proxy: &ZwpTabletManagerV2,
        _event: <ZwpTabletManagerV2 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpTabletSeatV2, ()> for LosaApp {
    fn event(
        _state: &mut Self,
        _proxy: &ZwpTabletSeatV2,
        _event: zwp_tablet_seat_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }

    wayland_client::event_created_child!(LosaApp, ZwpTabletSeatV2, [
        zwp_tablet_seat_v2::EVT_TABLET_ADDED_OPCODE => (ZwpTabletV2, ()),
        zwp_tablet_seat_v2::EVT_TOOL_ADDED_OPCODE => (ZwpTabletToolV2, ()),
        zwp_tablet_seat_v2::EVT_PAD_ADDED_OPCODE => (ZwpTabletPadV2, ()),
    ]);
}

impl Dispatch<ZwpTabletV2, ()> for LosaApp {
    fn event(
        _state: &mut Self,
        _proxy: &ZwpTabletV2,
        _event: <ZwpTabletV2 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpTabletPadV2, ()> for LosaApp {
    fn event(
        state: &mut Self,
        _proxy: &ZwpTabletPadV2,
        event: <ZwpTabletPadV2 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wayland_protocols::wp::tablet::zv2::client::zwp_tablet_pad_v2::Event::Button {
            button,
            state: btn_state,
            ..
        } = event
        {
            if matches!(
                btn_state,
                wayland_client::WEnum::Value(
                    wayland_protocols::wp::tablet::zv2::client::zwp_tablet_pad_v2::ButtonState::Pressed
                )
            ) {
                let name = with_modifiers_prefix(&format!("PadBtn{}", button + 1), state.modifiers);
                if let Some(target) = state.rebinding {
                    state.finish_rebind(target, name);
                } else {
                    state.apply_shortcut_name(&name, qh);
                }
            }
        }
    }
}

impl Dispatch<ZwpTabletToolV2, ()> for LosaApp {
    fn event(
        state: &mut Self,
        tool: &ZwpTabletToolV2,
        event: zwp_tablet_tool_v2::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwp_tablet_tool_v2::Event::ProximityIn {
                serial, surface, ..
            } => {
                state.tablet_on_surface = &surface == state.layer_surface.wl_surface();
                if state.tablet_on_surface {
                    state.last_pointer_serial = serial;
                    state.pointer_inside = true;
                    if !state.passthrough && (!state.config.show_cursor_dot && state.canvas.tool != Tool::Eraser) {
                        // Keep default or dot cursor
                    } else if !state.passthrough {
                        let hotspot = (CURSOR_SIZE / 2) as i32;
                        tool.set_cursor(serial, Some(&state.cursor_surface), hotspot, hotspot);
                    }
                    if !state.passthrough && !state.keyboard_focused {
                        state
                            .layer_surface
                            .set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
                        state.layer_surface.commit();
                    }
                }
            }
            zwp_tablet_tool_v2::Event::ProximityOut => {
                state.tablet_on_surface = false;
                if state.tablet_down {
                    state.tablet_down = false;
                    state.erasing_instant = false;
                    if state.canvas.end_stroke() {
                        state.committed_dirty = true;
                        state.needs_redraw = true;
                    }
                }
            }
            zwp_tablet_tool_v2::Event::Motion { x, y } => {
                if !state.tablet_on_surface {
                    return;
                }
                let (px, py) = (x as f32, y as f32);
                state.pointer_pos = (px, py);
                if !state.passthrough {
                    if state.canvas.tool == Tool::Eraser {
                        state.eraser_trail.push_back((px, py, Instant::now()));
                        if state.eraser_trail.len() > 20 {
                            state.eraser_trail.pop_front();
                        }
                        state.needs_redraw = true;
                    }
                    if state.tablet_down {
                        if state.erasing_instant {
                            if state.canvas.erase_at(px, py) {
                                state.committed_dirty = true;
                            }
                            state.needs_redraw = true;
                        } else if state.canvas.active.is_some() {
                            state.canvas.extend_stroke(px, py);
                            state.needs_redraw = true;
                        }
                    }
                }
            }
            zwp_tablet_tool_v2::Event::Down { .. } => {
                if !state.tablet_on_surface {
                    return;
                }
                state.tablet_down = true;
                let (px, py) = state.pointer_pos;
                if state.handle_hud_click(px, py, qh) {
                    return;
                }
                if !state.passthrough {
                    if state.canvas.tool == Tool::Eraser
                        && state.canvas.eraser_mode == EraserMode::Instant
                    {
                        state.erasing_instant = true;
                        if state.canvas.erase_at(px, py) {
                            state.committed_dirty = true;
                            state.needs_redraw = true;
                        }
                    } else {
                        state.canvas.begin_stroke(px, py);
                        state.needs_redraw = true;
                    }
                }
            }
            zwp_tablet_tool_v2::Event::Up => {
                state.tablet_down = false;
                state.erasing_instant = false;
                if state.canvas.end_stroke() {
                    state.committed_dirty = true;
                    state.needs_redraw = true;
                }
            }
            zwp_tablet_tool_v2::Event::Button {
                button,
                state: btn_state,
                ..
            } => {
                if matches!(btn_state, wayland_client::WEnum::Value(zwp_tablet_tool_v2::ButtonState::Pressed)) {
                    if let Some(btn_name) = tablet_button_to_name(button) {
                        let full = with_modifiers_prefix(&btn_name, state.modifiers);
                        if let Some(target) = state.rebinding {
                            state.finish_rebind(target, full);
                            return;
                        }
                        if state.apply_shortcut_name(&full, qh) {
                            return;
                        }
                    }
                    if button == BTN_RIGHT || button == 0x14b || button == 0x14c {
                        if state.canvas.undo() {
                            state.committed_dirty = true;
                            state.needs_redraw = true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

const NIRI_BIND_START: &str = "// losa-auto-toggle-start";
const NIRI_BIND_END: &str = "// losa-auto-toggle-end";

fn is_niri_session() -> bool {
    std::env::var_os("NIRI_SOCKET").is_some()
        || std::env::var("XDG_CURRENT_DESKTOP")
            .map(|d| d.eq_ignore_ascii_case("niri"))
            .unwrap_or(false)
}

fn niri_config_path() -> Option<std::path::PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        Some(std::path::PathBuf::from(xdg).join("niri").join("config.kdl"))
    } else {
        std::env::var("HOME")
            .ok()
            .map(|h| std::path::PathBuf::from(h).join(".config").join("niri").join("config.kdl"))
    }
}

fn to_niri_kdl_shortcut(shortcut: &str) -> Option<String> {
    let parts: Vec<&str> = shortcut.split('+').filter(|p| !p.is_empty()).collect();
    let key = *parts.last()?;
    let has_modifier = parts.len() > 1;
    let is_fn_key = key.len() >= 2
        && (key.starts_with('F') || key.starts_with('f'))
        && key[1..].chars().all(|c| c.is_ascii_digit());
    if !has_modifier && !is_fn_key {
        return None;
    }

    let mut out = Vec::with_capacity(parts.len());
    for &m in &parts[..parts.len() - 1] {
        let norm = if m.eq_ignore_ascii_case("ctrl") {
            "Ctrl"
        } else if m.eq_ignore_ascii_case("alt") {
            "Alt"
        } else if m.eq_ignore_ascii_case("super") {
            "Super"
        } else if m.eq_ignore_ascii_case("shift") {
            "Shift"
        } else {
            m
        };
        out.push(norm.to_string());
    }

    let mapped_key = if key.eq_ignore_ascii_case("enter") {
        "Return".to_string()
    } else if key.len() == 1 && key.chars().all(|c| c.is_ascii_alphabetic()) {
        key.to_ascii_uppercase()
    } else if is_fn_key {
        format!("F{}", &key[1..])
    } else {
        key.to_string()
    };
    out.push(mapped_key);
    Some(out.join("+"))
}

fn strip_niri_toggle_bind(content: &str) -> String {
    let mut kept = Vec::new();
    let mut skipping = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == NIRI_BIND_START {
            skipping = true;
            continue;
        }
        if skipping {
            if trimmed == NIRI_BIND_END {
                skipping = false;
            }
            continue;
        }
        kept.push(line);
    }
    let mut out = kept.join("\n");
    if content.ends_with('\n') && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn sync_niri_toggle_bind(shortcut: &str) -> bool {
    if !is_niri_session() {
        return false;
    }
    let Some(path) = niri_config_path() else {
        return false;
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return false;
    };
    let cleaned = strip_niri_toggle_bind(&raw);

    let Some(kdl_key) = to_niri_kdl_shortcut(shortcut) else {
        if cleaned != raw {
            let _ = std::fs::write(&path, cleaned);
        }
        return false;
    };

    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.into_os_string().into_string().ok())
        .unwrap_or_else(|| "losa".to_string());
    let bind_block = format!(
        "    {NIRI_BIND_START}\n    {kdl_key} hotkey-overlay-title=\"Losa: Toggle Draw / Passthrough\" {{ spawn \"{exe}\" \"toggle\"; }}\n    {NIRI_BIND_END}"
    );

    let mut lines: Vec<String> = cleaned.lines().map(|l| l.to_string()).collect();
    let Some(binds_idx) = lines.iter().position(|l| l.trim() == "binds {") else {
        return false;
    };
    lines.insert(binds_idx + 1, bind_block);
    let mut updated = lines.join("\n");
    if cleaned.ends_with('\n') || !updated.ends_with('\n') {
        updated.push('\n');
    }
    if updated != raw && std::fs::write(&path, &updated).is_ok() {
        return true;
    }
    updated == raw
}

fn clear_niri_toggle_bind() {
    if !is_niri_session() {
        return;
    }
    let Some(path) = niri_config_path() else {
        return;
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return;
    };
    let cleaned = strip_niri_toggle_bind(&raw);
    if cleaned != raw {
        let _ = std::fs::write(&path, cleaned);
    }
}

#[cfg(test)]
mod tests {
    use super::{format_shortcut, to_niri_kdl_shortcut};
    use smithay_client_toolkit::seat::keyboard::{Keysym, Modifiers};

    #[test]
    fn to_niri_kdl_shortcut_handles_fn_and_modifiers() {
        assert_eq!(to_niri_kdl_shortcut("F1").as_deref(), Some("F1"));
        assert_eq!(
            to_niri_kdl_shortcut("Ctrl+Shift+a").as_deref(),
            Some("Ctrl+Shift+A")
        );
        assert_eq!(
            to_niri_kdl_shortcut("Super+Enter").as_deref(),
            Some("Super+Return")
        );
        assert_eq!(to_niri_kdl_shortcut("Tab"), None);
        assert_eq!(to_niri_kdl_shortcut("a"), None);
    }

    #[test]
    fn format_shortcut_preserves_shift_and_super_with_letters() {
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            format_shortcut(Keysym::A, ctrl_shift).as_deref(),
            Some("Ctrl+Shift+a")
        );

        let super_shift = Modifiers {
            logo: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            format_shortcut(Keysym::a, super_shift).as_deref(),
            Some("Super+Shift+a")
        );

        let all_mods = Modifiers {
            ctrl: true,
            alt: true,
            logo: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            format_shortcut(Keysym::A, all_mods).as_deref(),
            Some("Ctrl+Alt+Super+Shift+a")
        );

        let plain_shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            format_shortcut(Keysym::question, plain_shift).as_deref(),
            Some("?")
        );
    }
}
