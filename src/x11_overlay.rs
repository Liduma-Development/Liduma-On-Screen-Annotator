use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::time::{Duration, Instant};

use tiny_skia::PixmapMut;
use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, SO, SK};
use x11rb::protocol::xfixes;
use x11rb::protocol::xproto::{
    self, AtomEnum, ColormapAlloc, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask,
    GrabMode, ImageFormat, PropMode, Rectangle, VisualClass, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::canvas::{
    indicator_bounds, render_eraser_trail, render_pointer_indicator, CanvasState, EraserMode,
    Tool, TrailPoint,
};
use crate::config::{load_config, save_config, LosaConfig};
use crate::ipc::{bind_listener, socket_path, IpcCommand, IpcResponse, OverlayState};
use crate::overlay::{
    draw_hud_into, rgba_to_hsv, union_rect, HudAction, HudButton, ShortcutAction,
};
use crate::theme::{rgba_to_hex, Theme, ThemeMode};


struct X11App {
    conn: RustConnection,
    window: u32,
    pixmap: u32,
    gc: u32,
    width: u32,
    height: u32,

    pointer_pos: Option<(f32, f32)>,
    eraser_trail: VecDeque<(f32, f32, Instant)>,

    passthrough: bool,
    settings_open: bool,
    erasing_instant: bool,
    selected_color_slot: usize,
    rebinding: Option<ShortcutAction>,
    config: LosaConfig,
    exit: bool,
    needs_redraw: bool,
    committed_dirty: bool,
    last_draw: Instant,

    canvas: CanvasState,
    theme: Theme,
    hud_buttons: Vec<HudButton>,
    hud_rect: (i32, i32, i32, i32),

    committed_rgba: Vec<u8>,
    committed_bgra: Vec<u8>,
    patch_rgba: Vec<u8>,
    patch_bgra: Vec<u8>,
    prev_active_rect: Option<(i32, i32, i32, i32)>,

    ipc_listener: Option<UnixListener>,
    drawing_button: bool,
}

pub fn run_x11_overlay(theme_override: Option<ThemeMode>) -> Result<(), String> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        eprintln!(
            "losa: note — running --x11 inside a Wayland session (XWayland). \
             XWayland cannot grab keyboard input from native Wayland windows; \
             run 'losa' without --x11 for full exclusive keyboard capture."
        );
    }
    let (conn, screen_num) =
        RustConnection::connect(None).map_err(|e| format!("Failed to connect to X11: {e}"))?;

    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let width = screen.width_in_pixels as u32;
    let height = screen.height_in_pixels as u32;

    // Find 32-bit ARGB TrueColor visual for transparent overlay
    let visual32 = find_argb_visual(screen)
        .ok_or_else(|| "No 32-bit ARGB visual found on X11 (compositor required for transparency)".to_string())?;

    let colormap = conn.generate_id().map_err(|e| e.to_string())?;
    conn.create_colormap(ColormapAlloc::NONE, colormap, root, visual32)
        .map_err(|e| e.to_string())?;

    let window = conn.generate_id().map_err(|e| e.to_string())?;
    let event_mask = EventMask::EXPOSURE
        | EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::POINTER_MOTION
        | EventMask::LEAVE_WINDOW
        | EventMask::KEY_PRESS
        | EventMask::STRUCTURE_NOTIFY;

    conn.create_window(
        32,
        window,
        root,
        0,
        0,
        width as u16,
        height as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        visual32,
        &CreateWindowAux::new()
            .background_pixel(0)
            .border_pixel(0)
            .colormap(colormap)
            .override_redirect(1)
            .event_mask(event_mask),
    )
    .map_err(|e| format!("Failed to create X11 overlay window: {e}"))?;

    // Set window title & _NET_WM_STATE_ABOVE
    let _ = set_wm_hints(&conn, window);

    // Initialize XFixes (for input shape passthrough)
    let _ = xfixes::query_version(&conn, 4, 0);
    let _ = shape::query_version(&conn);

    let pixmap = conn.generate_id().map_err(|e| e.to_string())?;
    conn.create_pixmap(32, pixmap, window, width as u16, height as u16)
        .map_err(|e| e.to_string())?;

    let gc = conn.generate_id().map_err(|e| e.to_string())?;
    conn.create_gc(gc, pixmap, &CreateGCAux::new())
        .map_err(|e| e.to_string())?;

    conn.map_window(window).map_err(|e| e.to_string())?;
    let _ = conn.sync();
    if let Ok(cookie) = conn.grab_keyboard(
        false,
        window,
        x11rb::CURRENT_TIME,
        GrabMode::ASYNC,
        GrabMode::ASYNC,
    ) {
        let _ = cookie.reply();
    }
    let _ = conn.flush();

    let cfg = load_config();
    let theme_mode = theme_override.unwrap_or(cfg.theme_mode);
    let mut theme = Theme::detect_with_mode(theme_mode);
    theme.apply_custom_palette(&cfg.custom_palette);
    theme.apply_custom_accent(cfg.custom_accent.as_deref());
    let mut canvas = CanvasState::new(theme.palette[0]);
    canvas.eraser_mode = cfg.eraser_mode;
    let ipc_listener = bind_listener().ok();
    let _tray = crate::tray::spawn_tray();

    let mut app = X11App {
        conn,
        window,
        pixmap,
        gc,
        width,
        height,
        pointer_pos: None,
        eraser_trail: VecDeque::new(),
        passthrough: false,
        settings_open: false,
        erasing_instant: false,
        selected_color_slot: 0,
        rebinding: None,
        config: cfg,
        exit: false,
        needs_redraw: true,
        committed_dirty: true,
        last_draw: Instant::now() - Duration::from_secs(1),
        canvas,
        theme,
        hud_buttons: Vec::new(),
        hud_rect: (0, 0, 0, 0),
        committed_rgba: Vec::new(),
        committed_bgra: Vec::new(),
        patch_rgba: Vec::new(),
        patch_bgra: Vec::new(),
        prev_active_rect: None,
        ipc_listener,
        drawing_button: false,
    };

    app.draw();
    app.needs_redraw = false;

    while !app.exit {
        while let Some(event) = app.conn.poll_for_event().map_err(|e| e.to_string())? {
            app.handle_event(event);
        }

        app.poll_ipc();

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

        if app.needs_redraw && app.last_draw.elapsed() >= Duration::from_millis(12) {
            app.draw();
            app.needs_redraw = false;
            app.last_draw = Instant::now();
        }

        let _ = app.conn.flush();
        std::thread::sleep(Duration::from_millis(4));
    }

    let _ = app.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
    let _ = app.conn.free_gc(app.gc);
    let _ = app.conn.free_pixmap(app.pixmap);
    let _ = app.conn.destroy_window(app.window);
    let _ = app.conn.flush();

    let sock = socket_path();
    if sock.exists() {
        let _ = std::fs::remove_file(sock);
    }
    Ok(())
}

fn find_argb_visual(screen: &xproto::Screen) -> Option<u32> {
    for depth in &screen.allowed_depths {
        if depth.depth == 32 {
            for vis in &depth.visuals {
                if vis.class == VisualClass::TRUE_COLOR {
                    return Some(vis.visual_id);
                }
            }
        }
    }
    None
}

fn set_wm_hints(conn: &RustConnection, window: u32) -> Result<(), String> {
    let wm_name = b"Losa Overlay";
    conn.change_property(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        8,
        wm_name.len() as u32,
        wm_name,
    )
    .map_err(|e| e.to_string())?;

    if let (Ok(state_atom), Ok(above_atom)) = (
        conn.intern_atom(false, b"_NET_WM_STATE"),
        conn.intern_atom(false, b"_NET_WM_STATE_ABOVE"),
    ) {
        if let (Ok(s), Ok(a)) = (state_atom.reply(), above_atom.reply()) {
            let data = a.atom.to_ne_bytes();
            let _ = conn.change_property(
                PropMode::REPLACE,
                window,
                s.atom,
                AtomEnum::ATOM,
                32,
                1,
                &data,
            );
        }
    }
    Ok(())
}

impl X11App {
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

    fn poll_ipc(&mut self) {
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
                                self.apply_ipc_command(cmd);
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

    fn apply_ipc_command(&mut self, cmd: IpcCommand) {
        match cmd {
            IpcCommand::Ping | IpcCommand::GetState => {}
            IpcCommand::TogglePassthrough => self.set_passthrough(!self.passthrough),
            IpcCommand::SetPassthrough(p) => self.set_passthrough(p),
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
                self.config.theme_mode = tm;
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::CycleThemeMode => {
                let tm = self.theme.mode.cycle();
                self.theme = Theme::detect_with_mode(tm);
                self.theme.apply_custom_palette(&self.config.custom_palette);
                self.config.theme_mode = tm;
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::ToggleCursorDot => {
                self.config.show_cursor_dot = !self.config.show_cursor_dot;
                save_config(&self.config);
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
                    self.set_passthrough(false);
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
            IpcCommand::Quit => self.exit = true,
        }
    }

    fn set_passthrough(&mut self, passthrough: bool) {
        if self.passthrough == passthrough {
            return;
        }
        self.passthrough = passthrough;
        self.canvas.active = None;
        self.drawing_button = false;
        self.update_input_shape();
        if passthrough {
            let _ = self.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
        } else {
            let _ = self.conn.grab_keyboard(
                false,
                self.window,
                x11rb::CURRENT_TIME,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            );
        }
        self.committed_dirty = true;
        self.needs_redraw = true;
    }

    fn update_input_shape(&self) {
        if self.passthrough {
            let (x, y, w, h) = self.hud_rect;
            let rects = if w > 0 && h > 0 {
                vec![Rectangle {
                    x: x as i16,
                    y: y as i16,
                    width: w as u16,
                    height: h as u16,
                }]
            } else {
                Vec::new()
            };
            if let Ok(region) = self.conn.generate_id() {
                if xfixes::create_region(&self.conn, region, &rects).is_ok() {
                    let _ = xfixes::set_window_shape_region(
                        &self.conn,
                        self.window,
                        SK::INPUT,
                        0,
                        0,
                        region,
                    );
                    let _ = xfixes::destroy_region(&self.conn, region);
                    return;
                }
            }
            let _ = shape::rectangles(
                &self.conn,
                SO::SET,
                SK::INPUT,
                xproto::ClipOrdering::UNSORTED,
                self.window,
                0,
                0,
                &rects,
            );
        } else {
            let full = [Rectangle {
                x: 0,
                y: 0,
                width: self.width as u16,
                height: self.height as u16,
            }];
            let _ = shape::rectangles(
                &self.conn,
                SO::SET,
                SK::INPUT,
                xproto::ClipOrdering::UNSORTED,
                self.window,
                0,
                0,
                &full,
            );
        }
    }

    fn draw(&mut self) {
        let width = self.width.max(1);
        let height = self.height.max(1);
        let needed = (width * height * 4) as usize;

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
                let mut sv_rect = (0.0, 0.0, 0.0, 0.0);
                let mut hue_rect = (0.0, 0.0, 0.0, 0.0);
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
                    rgba_to_hsv(self.canvas.color),
                    self.config.custom_accent.is_some(),
                    &self.theme,
                    self.pointer_pos,
                    &mut buttons,
                    &mut hud_rect,
                    &mut sv_rect,
                    &mut hue_rect,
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

        let pointer_opt = if !self.passthrough
            && (self.config.show_cursor_dot || self.canvas.tool == Tool::Eraser)
        {
            self.pointer_pos
        } else {
            None
        };

        let active_rect = self.canvas.active_bounds(width, height);
        let ind_rect = indicator_bounds(pointer_opt, &trail_pts, self.canvas.width, width, height);
        let curr_active_rect = union_rect(active_rect, ind_rect);
        let dirty_patch = union_rect(self.prev_active_rect, curr_active_rect);

        if full_damage {
            self.put_bgra_strips(0, 0, width, height, &self.committed_bgra);
        } else if let Some((px, py, pw, ph)) = dirty_patch {
            let pw_u = pw as u32;
            let ph_u = ph as u32;
            let patch_bytes = (pw_u * ph_u * 4) as usize;
            self.patch_rgba.resize(patch_bytes, 0);
            self.patch_bgra.resize(patch_bytes, 0);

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

            for (src, dst) in self
                .patch_rgba
                .chunks_exact(4)
                .zip(self.patch_bgra.chunks_exact_mut(4))
            {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = src[3];
            }

            self.put_bgra_strips(px as i16, py as i16, pw_u, ph_u, &self.patch_bgra);
        }

        let (dmg_x, dmg_y, dmg_w, dmg_h) = if full_damage {
            (0, 0, width as i32, height as i32)
        } else {
            dirty_patch.unwrap_or((0, 0, width as i32, height as i32))
        };
        self.prev_active_rect = curr_active_rect;

        let _ = self.conn.copy_area(
            self.pixmap,
            self.window,
            self.gc,
            dmg_x as i16,
            dmg_y as i16,
            dmg_x as i16,
            dmg_y as i16,
            dmg_w.max(1) as u16,
            dmg_h.max(1) as u16,
        );

        if self.passthrough {
            self.update_input_shape();
        }
    }

    fn put_bgra_strips(&self, x: i16, y: i16, w: u32, h: u32, bgra: &[u8]) {
        let strip_rows = 64u32;
        let row_bytes = (w * 4) as usize;
        let mut row = 0u32;
        while row < h {
            let rows_now = strip_rows.min(h - row);
            let start = (row as usize) * row_bytes;
            let end = start + (rows_now as usize) * row_bytes;
            let _ = self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                self.pixmap,
                self.gc,
                w as u16,
                rows_now as u16,
                x,
                y + row as i16,
                0,
                32,
                &bgra[start..end],
            );
            row += rows_now;
        }
    }

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::Expose(e) if e.count == 0 => {
                let _ = self.conn.copy_area(
                    self.pixmap,
                    self.window,
                    self.gc,
                    e.x as i16,
                    e.y as i16,
                    e.x as i16,
                    e.y as i16,
                    e.width,
                    e.height,
                );
            }
            Event::MapNotify(_) if !self.passthrough => {
                let _ = self.conn.grab_keyboard(
                    false,
                    self.window,
                    x11rb::CURRENT_TIME,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                );
            }
            Event::ButtonPress(e) => {
                if !self.passthrough {
                    let _ = self.conn.grab_keyboard(
                        false,
                        self.window,
                        x11rb::CURRENT_TIME,
                        GrabMode::ASYNC,
                        GrabMode::ASYNC,
                    );
                }
                let (x, y) = (e.event_x as f32, e.event_y as f32);
                match e.detail {
                    1 => {
                        if self.handle_hud_click(x, y) {
                            return;
                        }
                        if !self.passthrough {
                            self.drawing_button = true;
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
                    }
                    4 if !self.passthrough => {
                        self.canvas.width = (self.canvas.width + 1.0).clamp(1.0, 32.0);
                        self.needs_redraw = true;
                    }
                    5 if !self.passthrough => {
                        self.canvas.width = (self.canvas.width - 1.0).clamp(1.0, 32.0);
                        self.needs_redraw = true;
                    }
                    btn if btn >= 2 && btn != 4 && btn != 5 && btn != 6 && btn != 7 => {
                        let btn_name = match btn {
                            2 => "MouseMiddle".to_string(),
                            3 => "MouseRight".to_string(),
                            8 => "MouseBack".to_string(),
                            9 => "MouseForward".to_string(),
                            _ => format!("Mouse{btn}"),
                        };
                        if let Some(target) = self.rebinding {
                            self.rebinding = None;
                            match target {
                                ShortcutAction::TogglePassthrough => self.config.shortcuts.toggle_passthrough = btn_name,
                                ShortcutAction::ToggleCursorDot => self.config.shortcuts.toggle_cursor_dot = btn_name,
                                ShortcutAction::ToggleHud => self.config.shortcuts.toggle_hud = btn_name,
                                ShortcutAction::OpenSettings => self.config.shortcuts.open_settings = btn_name,
                                ShortcutAction::Undo => self.config.shortcuts.undo = btn_name,
                                ShortcutAction::Redo => self.config.shortcuts.redo = btn_name,
                                ShortcutAction::Clear => self.config.shortcuts.clear = btn_name,
                                ShortcutAction::SwapColors => self.config.shortcuts.swap_colors = btn_name,
                                ShortcutAction::ToolPen => self.config.shortcuts.tool_pen = btn_name,
                                ShortcutAction::ToolHighlighter => self.config.shortcuts.tool_highlighter = btn_name,
                                ShortcutAction::ToolArrow => self.config.shortcuts.tool_arrow = btn_name,
                                ShortcutAction::ToolLine => self.config.shortcuts.tool_line = btn_name,
                                ShortcutAction::ToolRect => self.config.shortcuts.tool_rect = btn_name,
                                ShortcutAction::ToolCircle => self.config.shortcuts.tool_circle = btn_name,
                                ShortcutAction::ToolEraser => self.config.shortcuts.tool_eraser = btn_name,
                                ShortcutAction::Quit => self.config.shortcuts.quit = btn_name,
                            }
                            save_config(&self.config);
                            if self.passthrough {
                                let _ = self.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
                            }
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                            return;
                        }
                        let sc = &self.config.shortcuts;
                        if btn_name.eq_ignore_ascii_case(&sc.toggle_passthrough) {
                            self.set_passthrough(!self.passthrough);
                        } else if btn == 3 {
                            if self.canvas.undo() {
                                self.committed_dirty = true;
                                self.needs_redraw = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::LeaveNotify(_) => {
                self.pointer_pos = None;
                self.eraser_trail.clear();
                self.needs_redraw = true;
            }
            Event::MotionNotify(e) => {
                let (x, y) = (e.event_x as f32, e.event_y as f32);
                self.pointer_pos = Some((x, y));
                let (hx, hy, hw, hh) = self.hud_rect;
                if x >= hx as f32 && x <= (hx + hw) as f32 && y >= hy as f32 && y <= (hy + hh) as f32 {
                    self.committed_dirty = true;
                    self.needs_redraw = true;
                }
                if !self.passthrough {
                    if self.canvas.tool == Tool::Eraser {
                        self.eraser_trail.push_back((x, y, Instant::now()));
                        if self.eraser_trail.len() > 20 {
                            self.eraser_trail.pop_front();
                        }
                    }
                    if self.drawing_button {
                        if self.erasing_instant {
                            if self.canvas.erase_at(x, y) {
                                self.committed_dirty = true;
                            }
                        } else if self.canvas.active.is_some() {
                            self.canvas.extend_stroke(x, y);
                        }
                    }
                    self.needs_redraw = true;
                }
            }
            Event::ButtonRelease(e) => {
                if e.detail == 1 && self.drawing_button {
                    self.drawing_button = false;
                    self.erasing_instant = false;
                    if self.canvas.end_stroke() {
                        self.committed_dirty = true;
                        self.needs_redraw = true;
                    }
                }
            }
            Event::KeyPress(e) => {
                if let Some(target_action) = self.rebinding {
                    if e.detail == 9 {
                        self.rebinding = None;
                        self.committed_dirty = true;
                        self.needs_redraw = true;
                        return;
                    }
                    if is_x11_modifier_keycode(e.detail) {
                        return;
                    }
                    if let Some(key_name) = x11_keycode_to_shortcut(e.detail, e.state.into()) {
                        self.rebinding = None;
                        match target_action {
                            ShortcutAction::TogglePassthrough => {
                                self.config.shortcuts.toggle_passthrough = key_name;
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
                        self.committed_dirty = true;
                        self.needs_redraw = true;
                    }
                    return;
                }

                if let Some(name) = x11_keycode_to_shortcut(e.detail, e.state.into()) {
                    let sc = &self.config.shortcuts;
                    if name.eq_ignore_ascii_case(&sc.toggle_passthrough) || e.detail == 9 {
                        self.set_passthrough(!self.passthrough);
                        return;
                    }
                    if name.eq_ignore_ascii_case(&sc.toggle_cursor_dot) {
                        self.config.show_cursor_dot = !self.config.show_cursor_dot;
                        save_config(&self.config);
                        self.committed_dirty = true;
                        self.needs_redraw = true;
                        return;
                    }
                    if name.eq_ignore_ascii_case(&sc.toggle_hud) {
                        self.config.hide_hud = !self.config.hide_hud;
                        save_config(&self.config);
                        self.committed_dirty = true;
                        self.needs_redraw = true;
                        return;
                    }
                    if name.eq_ignore_ascii_case(&sc.open_settings) {
                        self.settings_open = !self.settings_open;
                        self.committed_dirty = true;
                        self.needs_redraw = true;
                        return;
                    }
                    if name.eq_ignore_ascii_case(&sc.quit) {
                        self.exit = true;
                        return;
                    }
                    if name.eq_ignore_ascii_case(&sc.undo) {
                        if self.canvas.undo() {
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                        return;
                    }
                    if name.eq_ignore_ascii_case(&sc.redo) {
                        if self.canvas.redo() {
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                        return;
                    }
                    if name.eq_ignore_ascii_case(&sc.clear) {
                        if self.canvas.clear() {
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                        return;
                    }
                    if name.eq_ignore_ascii_case(&sc.swap_colors) {
                        let next_slot = if self.selected_color_slot == 0 { 1 } else { 0 };
                        if let Some(&c) = self.theme.palette.get(next_slot) {
                            self.selected_color_slot = next_slot;
                            self.canvas.color = c;
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                        return;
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
                        self.select_tool(tool);
                        return;
                    }
                }

                // Standard evdev keycodes (+8 offset in X11)
                match e.detail {
                    9 => self.set_passthrough(!self.passthrough), // Esc
                    34 | 20 => {
                        self.canvas.width = (self.canvas.width - 1.0).clamp(1.0, 32.0);
                        self.needs_redraw = true;
                    }
                    35 | 21 => {
                        self.canvas.width = (self.canvas.width + 1.0).clamp(1.0, 32.0);
                        self.needs_redraw = true;
                    }
                    119 => {
                        if self.canvas.clear() {
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn select_tool(&mut self, tool: Tool) {
        self.canvas.tool = tool;
        self.committed_dirty = true;
        self.needs_redraw = true;
    }

    fn handle_hud_click(&mut self, x: f32, y: f32) -> bool {
        let hit = self
            .hud_buttons
            .iter()
            .find(|b| b.contains(x, y))
            .map(|b| b.action);
        let Some(action) = hit else {
            return false;
        };
        match action {
            HudAction::ToggleMode => self.set_passthrough(!self.passthrough),
            HudAction::SelectTool(t) => self.select_tool(t),
            HudAction::SelectColor(idx) => {
                if let Some(&c) = self.theme.palette.get(idx) {
                    self.selected_color_slot = idx;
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
                self.rebinding = None;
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
                self.config.theme_mode = tm;
                save_config(&self.config);
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::ToggleCursorDot => {
                self.config.show_cursor_dot = !self.config.show_cursor_dot;
                save_config(&self.config);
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
            HudAction::SavePickedColor => {
                let slot = self.selected_color_slot.min(5);
                if slot < self.theme.palette.len() {
                    self.theme.palette[slot] = self.canvas.color;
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
                }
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
                if self.rebinding.is_some() {
                    let _ = self.conn.grab_keyboard(
                        false,
                        self.window,
                        x11rb::CURRENT_TIME,
                        GrabMode::ASYNC,
                        GrabMode::ASYNC,
                    );
                } else if self.passthrough {
                    let _ = self.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
                }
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

fn is_x11_modifier_keycode(code: u8) -> bool {
    matches!(code, 37 | 50 | 62 | 64 | 66 | 105 | 108 | 133 | 134)
}

fn x11_keycode_to_shortcut(code: u8, state: u16) -> Option<String> {
    let base = match code {
        23 => "Tab",
        65 => "Space",
        36 => "Enter",
        22 => "BackSpace",
        119 => "Delete",
        113 => "Left",
        114 => "Right",
        111 => "Up",
        116 => "Down",
        10 => "1",
        11 => "2",
        12 => "3",
        13 => "4",
        14 => "5",
        15 => "6",
        16 => "7",
        17 => "8",
        18 => "9",
        19 => "0",
        24 => "q",
        25 => "w",
        26 => "e",
        27 => "r",
        28 => "t",
        29 => "y",
        30 => "u",
        31 => "i",
        32 => "o",
        33 => "p",
        38 => "a",
        39 => "s",
        40 => "d",
        41 => "f",
        42 => "g",
        43 => "h",
        44 => "j",
        45 => "k",
        46 => "l",
        52 => "z",
        53 => "x",
        54 => "c",
        55 => "v",
        56 => "b",
        57 => "n",
        58 => "m",
        59 => ",",
        60 => ".",
        61 => "/",
        67 => "F1",
        68 => "F2",
        69 => "F3",
        70 => "F4",
        71 => "F5",
        72 => "F6",
        73 => "F7",
        74 => "F8",
        75 => "F9",
        76 => "F10",
        95 => "F11",
        96 => "F12",
        _ => return None,
    };
    let ctrl = (state & (1 << 2)) != 0;
    let alt = (state & (1 << 3)) != 0;
    let super_key = (state & (1 << 6)) != 0;
    let shift = (state & 1) != 0;
    let mut out = String::new();
    if ctrl {
        out.push_str("Ctrl+");
    }
    if alt {
        out.push_str("Alt+");
    }
    if super_key {
        out.push_str("Super+");
    }
    if shift && (ctrl || alt || super_key || base.len() > 1) {
        out.push_str("Shift+");
    }
    out.push_str(base);
    Some(out)
}
