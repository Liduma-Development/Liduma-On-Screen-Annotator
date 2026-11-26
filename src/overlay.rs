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
use wayland_client::{Connection, QueueHandle};

use crate::canvas::{
    indicator_bounds, render_eraser_trail, render_pointer_indicator, CanvasState, EraserMode,
    Tool, TrailPoint,
};
use crate::config::{load_config, save_config, LosaConfig};
use crate::ipc::{bind_listener, socket_path, IpcCommand, IpcResponse, OverlayState};
use crate::theme::{Rgba, Theme, ThemeMode};


#[derive(Debug, Clone, Copy)]
pub(crate) struct HudButton {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub action: HudAction,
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

    pointer: Option<ThemedPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer_pos: (f32, f32),
    pointer_inside: bool,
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
    settings_open: bool,
    erasing_instant: bool,
    canvas: CanvasState,
    theme: Theme,
    hud_buttons: Vec<HudButton>,
    hud_rect: (i32, i32, i32, i32),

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
    layer_surface.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
    layer_surface.commit();

    let pool = SlotPool::new(1920 * 1080 * 4 * 2, &shm)
        .map_err(|e| format!("Failed to create SHM pool: {e}"))?;

    let cfg = load_config();
    let theme_mode = theme_override.unwrap_or(cfg.theme_mode);
    let theme = Theme::detect_with_mode(theme_mode);
    let mut canvas = CanvasState::new(theme.accent);
    canvas.eraser_mode = cfg.eraser_mode;
    let ipc_listener = bind_listener().ok();
    let _tray = crate::tray::spawn_tray();

    let mut app = LosaApp {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor_state,
        shm,
        layer_shell,
        layer_surface,
        pool,
        pointer: None,
        keyboard: None,
        pointer_pos: (0.0, 0.0),
        pointer_inside: false,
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
        settings_open: false,
        erasing_instant: false,
        canvas,
        theme,
        hud_buttons: Vec::new(),
        hud_rect: (0, 0, 0, 0),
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
                    self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::SetColor(c) => {
                self.canvas.color = c;
                    self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::SetWidth(w) => {
                self.canvas.width = w.clamp(1.0, 32.0);
                    self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::SetEraserMode(m) => {
                self.canvas.eraser_mode = m;
                save_config(&LosaConfig {
                    eraser_mode: m,
                    theme_mode: self.theme.mode,
                });
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::ToggleEraserMode => {
                let m = self.canvas.eraser_mode.toggle();
                self.canvas.eraser_mode = m;
                save_config(&LosaConfig {
                    eraser_mode: m,
                    theme_mode: self.theme.mode,
                });
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::SetThemeMode(tm) => {
                self.theme = Theme::detect_with_mode(tm);
                save_config(&LosaConfig {
                    eraser_mode: self.canvas.eraser_mode,
                    theme_mode: tm,
                });
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::CycleThemeMode => {
                let tm = self.theme.mode.cycle();
                self.theme = Theme::detect_with_mode(tm);
                save_config(&LosaConfig {
                    eraser_mode: self.canvas.eraser_mode,
                    theme_mode: tm,
                });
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

    fn set_passthrough(&mut self, passthrough: bool, _qh: &QueueHandle<Self>) {
        if self.passthrough == passthrough {
            return;
        }
        self.passthrough = passthrough;
        self.canvas.active = None;
        self.update_input_region();
        if passthrough {
            self.layer_surface
                .set_keyboard_interactivity(KeyboardInteractivity::None);
        } else {
            self.layer_surface
                .set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
        }
        self.layer_surface.commit();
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

    fn update_system_cursor(&self, conn: &Connection) {
        if let Some(pointer) = &self.pointer {
            let _ = pointer.set_cursor(conn, CursorIcon::Default);
        }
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
                self.canvas.render_committed(&mut pixmap);
                let mut buttons = std::mem::take(&mut self.hud_buttons);
                let mut hud_rect = self.hud_rect;
                draw_hud_into(
                    &mut pixmap,
                    width,
                    self.passthrough,
                    self.settings_open,
                    self.canvas.tool,
                    self.canvas.eraser_mode,
                    self.canvas.width,
                    self.canvas.color,
                    &self.theme,
                    &mut buttons,
                    &mut hud_rect,
                );
                self.hud_buttons = buttons;
                self.hud_rect = hud_rect;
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

        let pointer_opt = if !self.passthrough && self.pointer_inside {
            Some(self.pointer_pos)
        } else {
            None
        };

        let active_rect = self.canvas.active_bounds(width, height);
        let ind_rect = indicator_bounds(pointer_opt, &trail_pts, self.canvas.width, width, height);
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

        // If an active stroke, pointer dot, or eraser trail is visible, rasterize & swizzle ONLY its bounding patch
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
                if let Some((mx, my)) = pointer_opt {
                    render_pointer_indicator(
                        &mut patch_pixmap,
                        mx,
                        my,
                        self.canvas.color,
                        self.canvas.width,
                        self.canvas.tool,
                        dx,
                        dy,
                    );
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
                    self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::SelectColor(idx) => {
                if let Some(&c) = self.theme.palette.get(idx) {
                    self.canvas.color = c;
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
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::ToggleEraserMode => {
                let m = self.canvas.eraser_mode.toggle();
                self.canvas.eraser_mode = m;
                save_config(&LosaConfig {
                    eraser_mode: m,
                    theme_mode: self.theme.mode,
                });
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::CycleThemeMode => {
                let tm = self.theme.mode.cycle();
                self.theme = Theme::detect_with_mode(tm);
                save_config(&LosaConfig {
                    eraser_mode: self.canvas.eraser_mode,
                    theme_mode: tm,
                });
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::WidthDown => {
                self.canvas.width = (self.canvas.width - 1.0).clamp(1.0, 32.0);
                    self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::WidthUp => {
                self.canvas.width = (self.canvas.width + 1.0).clamp(1.0, 32.0);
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
    active_tool: Tool,
    eraser_mode: EraserMode,
    brush_width: f32,
    active_color: Rgba,
    theme: &Theme,
    hud_buttons: &mut Vec<HudButton>,
    hud_rect: &mut (i32, i32, i32, i32),
) {
    hud_buttons.clear();

    let pill_w = 574.0_f32;
    let pill_h = 40.0_f32;
    let pill_x = ((width as f32) - pill_w) * 0.5;
    let pill_y = 14.0_f32;

    let total_h = if settings_open { pill_h + 44.0 } else { pill_h };
    *hud_rect = (
        pill_x as i32,
        pill_y as i32,
        pill_w as i32,
        total_h as i32,
    );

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

    // 7 tool buttons with crisp vector icons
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
    // Icon action buttons: Undo, Clear, Settings, Quit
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

    // Settings popover bar below pill
    if settings_open {
        let sp_w = 486.0_f32;
        let sp_h = 36.0_f32;
        let sp_x = pill_x + (pill_w - sp_w) * 0.5;
        let sp_y = pill_y + pill_h + 6.0;
        fill_rounded_rect(pixmap, sp_x, sp_y, sp_w, sp_h, 10.0, theme.bg);
        stroke_rounded_rect(pixmap, sp_x, sp_y, sp_w, sp_h, 10.0, 1.5, theme.accent);

        let scy = sp_y + 5.0;
        let sbh = 26.0;
        let mut sx = sp_x + 10.0;

        // Eraser mode toggle
        let em_w = 176.0;
        fill_rounded_rect(pixmap, sx, scy, em_w, sbh, 6.0, theme.surface);
        stroke_rounded_rect(pixmap, sx, scy, em_w, sbh, 6.0, 1.0, theme.accent);
        let em_label = match eraser_mode {
            EraserMode::Instant => "ERASER: INSTANT",
            EraserMode::Pixel => "ERASER: PIXEL",
        };
        draw_hud_text(pixmap, em_label, sx + 10.0, scy + 7.0, 12.0, theme.accent);
        hud_buttons.push(HudButton {
            x: sx,
            y: scy,
            w: em_w,
            h: sbh,
            action: HudAction::ToggleEraserMode,
        });
        sx += em_w + 8.0;

        // Theme mode toggle (AUTO / DARK / LIGHT)
        let tm_w = 136.0;
        fill_rounded_rect(pixmap, sx, scy, tm_w, sbh, 6.0, theme.surface);
        stroke_rounded_rect(pixmap, sx, scy, tm_w, sbh, 6.0, 1.0, theme.border);
        let tm_label = format!("THEME: {}", theme.mode.upper_label());
        draw_hud_text(pixmap, &tm_label, sx + 10.0, scy + 7.0, 12.0, theme.text);
        hud_buttons.push(HudButton {
            x: sx,
            y: scy,
            w: tm_w,
            h: sbh,
            action: HudAction::CycleThemeMode,
        });
        sx += tm_w + 10.0;

        // Width controls: [-] <num> [+]
        draw_hud_text(pixmap, "PX", sx, scy + 7.5, 11.0, theme.text_muted);
        sx += 18.0;

        fill_rounded_rect(pixmap, sx, scy, 24.0, sbh, 6.0, theme.surface);
        draw_hud_text(pixmap, "-", sx + 9.0, scy + 6.0, 14.0, theme.text);
        hud_buttons.push(HudButton {
            x: sx,
            y: scy,
            w: 24.0,
            h: sbh,
            action: HudAction::WidthDown,
        });
        sx += 28.0;

        let w_str = format!("{:.0}", brush_width);
        draw_hud_text(pixmap, &w_str, sx + 4.0, scy + 7.0, 12.0, theme.text);
        sx += 26.0;

        fill_rounded_rect(pixmap, sx, scy, 24.0, sbh, 6.0, theme.surface);
        draw_hud_text(pixmap, "+", sx + 7.5, scy + 6.0, 14.0, theme.text);
        hud_buttons.push(HudButton {
            x: sx,
            y: scy,
            w: 24.0,
            h: sbh,
            action: HudAction::WidthUp,
        });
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
        if let Ok(out) = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", "sans:weight=bold"])
            .output()
        {
            if out.status.success() {
                let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !p.is_empty() {
                    candidates.push(p);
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

        for path in candidates {
            if let Ok(bytes) = std::fs::read(&path) {
                if let Ok(font) =
                    fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default())
                {
                    return Some(font);
                }
            }
        }
        None
    })
    .as_ref()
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

    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}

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
                PointerEventKind::Enter { .. } => {
                    self.pointer_inside = true;
                    self.update_system_cursor(conn);
                    if !self.passthrough {
                        self.needs_redraw = true;
                    }
                }
                PointerEventKind::Leave { .. } => {
                    self.pointer_inside = false;
                    self.erasing_instant = false;
                    self.eraser_trail.clear();
                    if self.canvas.end_stroke() {
                        self.committed_dirty = true;
                    }
                    self.needs_redraw = true;
                }
                PointerEventKind::Motion { .. } => {
                    self.pointer_inside = true;
                    if !self.passthrough {
                        if self.canvas.tool == Tool::Eraser {
                            self.eraser_trail.push_back((x, y, Instant::now()));
                            if self.eraser_trail.len() > 20 {
                                self.eraser_trail.pop_front();
                            }
                        }
                        if self.erasing_instant {
                            if self.canvas.erase_at(x, y) {
                                self.committed_dirty = true;
                            }
                        } else if self.canvas.active.is_some() {
                            self.canvas.extend_stroke(x, y);
                        }
                        self.needs_redraw = true;
                    }
                }
                PointerEventKind::Press { button, .. } => {
                    self.pointer_inside = true;
                    if button == BTN_LEFT {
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
                    } else if button == BTN_RIGHT {
                        if self.canvas.undo() {
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                    }
                }
                PointerEventKind::Release { button, .. } => {
                    if button == BTN_LEFT {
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
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        match event.keysym {
            Keysym::Escape | Keysym::Tab => self.set_passthrough(!self.passthrough, qh),
            Keysym::q => self.exit = true,
            Keysym::_1 => {
                self.canvas.tool = Tool::Pen;
                    self.committed_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::_2 => {
                self.canvas.tool = Tool::Highlighter;
                    self.committed_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::_3 => {
                self.canvas.tool = Tool::Arrow;
                    self.committed_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::_4 => {
                self.canvas.tool = Tool::Line;
                    self.committed_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::_5 => {
                self.canvas.tool = Tool::Rect;
                    self.committed_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::_6 => {
                self.canvas.tool = Tool::Circle;
                    self.committed_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::_7 => {
                self.canvas.tool = Tool::Eraser;
                    self.committed_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::bracketleft | Keysym::minus => {
                self.canvas.width = (self.canvas.width - 1.0).clamp(1.0, 32.0);
                    self.needs_redraw = true;
            }
            Keysym::bracketright | Keysym::equal | Keysym::plus => {
                self.canvas.width = (self.canvas.width + 1.0).clamp(1.0, 32.0);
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
            Keysym::u => {
                if self.canvas.undo() {
                    self.committed_dirty = true;
                    self.needs_redraw = true;
                }
            }
            Keysym::r => {
                if self.canvas.redo() {
                    self.committed_dirty = true;
                    self.needs_redraw = true;
                }
            }
            Keysym::c | Keysym::Delete => {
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
