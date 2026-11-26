use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::time::Duration;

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
    PointerEvent, PointerEventKind, PointerHandler, BTN_LEFT, BTN_RIGHT,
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

use crate::canvas::{render_dot_cursor, rgba_to_bgra_inplace, CanvasState, Tool};
use crate::ipc::{bind_listener, socket_path, IpcCommand, IpcResponse, OverlayState};
use crate::theme::{Rgba, Theme};

const CURSOR_SIZE: u32 = 48;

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

    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    last_pointer_serial: u32,
    pointer_pos: (f32, f32),
    pointer_inside: bool,
    modifiers: Modifiers,

    width: u32,
    height: u32,
    configured: bool,
    needs_redraw: bool,
    committed_dirty: bool,
    frame_pending: bool,
    cursor_dirty: bool,
    exit: bool,

    committed_rgba: Vec<u8>,
    committed_bgra: Vec<u8>,
    patch_rgba: Vec<u8>,
    prev_active_rect: Option<(i32, i32, i32, i32)>,

    passthrough: bool,
    canvas: CanvasState,
    theme: Theme,
    hud_buttons: Vec<HudButton>,
    hud_rect: (i32, i32, i32, i32),

    ipc_listener: Option<UnixListener>,
}

pub fn run_overlay() -> Result<(), String> {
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
    let cursor_pool = SlotPool::new((CURSOR_SIZE * CURSOR_SIZE * 4 * 2) as usize, &shm)
        .map_err(|e| format!("Failed to create cursor SHM pool: {e}"))?;
    let cursor_surface = compositor_state.create_surface(&qh);

    let theme = Theme::detect();
    let canvas = CanvasState::new(theme.accent);
    let ipc_listener = bind_listener().ok();

    let mut app = LosaApp {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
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
        last_pointer_serial: 0,
        pointer_pos: (0.0, 0.0),
        pointer_inside: false,
        modifiers: Modifiers::default(),
        width: 1920,
        height: 1080,
        configured: false,
        needs_redraw: false,
        committed_dirty: true,
        frame_pending: false,
        cursor_dirty: true,
        exit: false,
        committed_rgba: Vec::new(),
        committed_bgra: Vec::new(),
        patch_rgba: Vec::new(),
        prev_active_rect: None,
        passthrough: false,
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

        if app.configured && app.needs_redraw && !app.frame_pending {
            app.draw(&qh);
            app.needs_redraw = false;
        }

        if app.cursor_dirty && app.pointer_inside && !app.passthrough {
            app.update_dot_cursor(&qh);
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
            self.cursor_dirty = true;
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

    fn update_dot_cursor(&mut self, _qh: &QueueHandle<Self>) {
        let Some(pointer) = &self.pointer else {
            return;
        };
        let stride = (CURSOR_SIZE * 4) as i32;
        let Ok((buffer, canvas)) = self.cursor_pool.create_buffer(
            CURSOR_SIZE as i32,
            CURSOR_SIZE as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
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
        pointer.set_cursor(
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
                self.canvas.render_committed(&mut pixmap);
                let mut buttons = std::mem::take(&mut self.hud_buttons);
                let mut hud_rect = self.hud_rect;
                draw_hud_into(
                    &mut pixmap,
                    width,
                    self.passthrough,
                    self.canvas.tool,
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

        let curr_active_rect = self.canvas.active_bounds(width, height);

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

        // If an active stroke is in progress, rasterize & swizzle ONLY its bounding patch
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
                self.canvas
                    .render_active_translated(&mut patch_pixmap, -(px as f32), -(py as f32));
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
            match union_rect(self.prev_active_rect, curr_active_rect) {
                Some(r) => r,
                None => (0, 0, width as i32, height as i32),
            }
        };
        self.prev_active_rect = curr_active_rect;

        let surface = self.layer_surface.wl_surface();
        surface.attach(Some(buffer.wl_buffer()), 0, 0);
        surface.damage_buffer(dmg_x, dmg_y, dmg_w, dmg_h);
        surface.frame(qh, surface.clone());
        self.frame_pending = true;
        surface.commit();

        if self.passthrough {
            self.update_input_region();
        }
    }

    fn draw_hud(&mut self, pixmap: &mut PixmapMut<'_>) {
        draw_hud_into(
            pixmap,
            self.width,
            self.passthrough,
            self.canvas.tool,
            self.canvas.color,
            &self.theme,
            &mut self.hud_buttons,
            &mut self.hud_rect,
        );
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
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::SelectColor(idx) => {
                if let Some(&c) = self.theme.palette.get(idx) {
                    self.canvas.color = c;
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
    active_tool: Tool,
    active_color: Rgba,
    theme: &Theme,
    hud_buttons: &mut Vec<HudButton>,
    hud_rect: &mut (i32, i32, i32, i32),
) {
    hud_buttons.clear();

    let pill_w = 576.0_f32;
    let pill_h = 40.0_f32;
    let pill_x = ((width as f32) - pill_w) * 0.5;
    let pill_y = 14.0_f32;
    *hud_rect = (
        pill_x as i32,
        pill_y as i32,
        pill_w as i32,
        pill_h as i32,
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
    draw_tiny_text(
        pixmap,
        if passthrough { "PASS" } else { "DRAW" },
        cx + 10.0,
        cy + 9.0,
        1.6,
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
        let tw = 34.0;
        let active = active_tool == tool;
        let bg = if active { theme.accent_soft } else { theme.surface };
        fill_rounded_rect(pixmap, cx, cy, tw, bh, 6.0, bg);
        if active {
            stroke_rounded_rect(pixmap, cx, cy, tw, bh, 6.0, 1.5, theme.accent);
        }
        draw_tiny_text(
            pixmap,
            tool.short_label(),
            cx + 5.0,
            cy + 9.0,
            1.4,
            if active { theme.accent } else { theme.text },
        );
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
    let actions = [
        ("UND", 34.0, HudAction::Undo, theme.surface),
        ("CLR", 34.0, HudAction::Clear, theme.surface),
        ("X", 24.0, HudAction::Quit, [120, 40, 44, 220]),
    ];
    for (label, aw, action, bg) in actions {
        fill_rounded_rect(pixmap, cx, cy, aw, bh, 6.0, bg);
        draw_tiny_text(
            pixmap,
            label,
            cx + if aw < 28.0 { 8.0 } else { 5.0 },
            cy + 9.0,
            1.4,
            theme.text,
        );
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

/// Minimal crisp 3x5 bitmap font renderer for HUD labels (zero external font files).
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
        'H' => [0b101, 0b101, 0b111, 0b101, 0b101],
        'I' => [0b111, 0b010, 0b010, 0b010, 0b111],
        'L' => [0b100, 0b100, 0b100, 0b100, 0b111],
        'N' => [0b101, 0b111, 0b111, 0b101, 0b101],
        'O' => [0b010, 0b101, 0b101, 0b101, 0b010],
        'P' => [0b110, 0b101, 0b110, 0b100, 0b100],
        'R' => [0b110, 0b101, 0b110, 0b101, 0b101],
        'S' => [0b011, 0b100, 0b010, 0b001, 0b110],
        'U' => [0b101, 0b101, 0b101, 0b101, 0b111],
        'W' => [0b101, 0b101, 0b111, 0b111, 0b101],
        'X' => [0b101, 0b101, 0b010, 0b101, 0b101],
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
            if let Ok(p) = self.seat_state.get_pointer(qh, &seat) {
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
                p.release();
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
        _conn: &Connection,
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
                    if !self.passthrough {
                        self.update_dot_cursor(qh);
                        self.cursor_dirty = false;
                    }
                }
                PointerEventKind::Leave { .. } => {
                    self.pointer_inside = false;
                    if self.canvas.end_stroke() {
                        self.committed_dirty = true;
                        self.needs_redraw = true;
                    }
                }
                PointerEventKind::Motion { .. } => {
                    if !self.passthrough && self.canvas.active.is_some() {
                        self.canvas.extend_stroke(x, y);
                        self.needs_redraw = true;
                    }
                }
                PointerEventKind::Press { button, .. } => {
                    if button == BTN_LEFT {
                        if self.handle_hud_click(x, y, qh) {
                            continue;
                        }
                        if !self.passthrough {
                            self.canvas.begin_stroke(x, y);
                            self.needs_redraw = true;
                        }
                    } else if button == BTN_RIGHT {
                        if self.canvas.undo() {
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                    }
                }
                PointerEventKind::Release { button, .. } => {
                    if button == BTN_LEFT && self.canvas.end_stroke() {
                        self.committed_dirty = true;
                        self.needs_redraw = true;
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
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::_2 => {
                self.canvas.tool = Tool::Highlighter;
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::_3 => {
                self.canvas.tool = Tool::Arrow;
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::_4 => {
                self.canvas.tool = Tool::Line;
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::_5 => {
                self.canvas.tool = Tool::Rect;
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::_6 => {
                self.canvas.tool = Tool::Circle;
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            Keysym::_7 => {
                self.canvas.tool = Tool::Eraser;
                self.cursor_dirty = true;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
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
