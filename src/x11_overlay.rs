use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::time::{Duration, Instant};

use tiny_skia::PixmapMut;
use x11rb::connection::Connection;
use x11rb::protocol::render::{self, ConnectionExt as _, PictType};
use x11rb::protocol::shape::{self, ConnectionExt as _, SO, SK};
use x11rb::protocol::xfixes::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, AtomEnum, ColormapAlloc, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask,
    ImageFormat, PropMode, Rectangle, VisualClass, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use crate::canvas::{render_dot_cursor, rgba_to_bgra_inplace, CanvasState, EraserMode, Tool};
use crate::config::{load_config, save_config, LosaConfig};
use crate::ipc::{bind_listener, socket_path, IpcCommand, IpcResponse, OverlayState};
use crate::overlay::{draw_hud_into, union_rect, HudAction, HudButton};
use crate::theme::Theme;

const CURSOR_SIZE: u32 = 48;

struct X11App {
    conn: RustConnection,
    window: u32,
    pixmap: u32,
    gc: u32,
    width: u32,
    height: u32,

    argb_format_id: Option<u32>,
    dot_cursor: Option<u32>,
    cursor_dirty: bool,

    passthrough: bool,
    settings_open: bool,
    erasing_instant: bool,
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

pub fn run_x11_overlay() -> Result<(), String> {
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

    // Initialize XFixes (for input shape passthrough) and Render (for ARGB dot cursor)
    let _ = xfixes::query_version(&conn, 4, 0);
    let _ = shape::query_version(&conn);
    let argb_format_id = query_argb32_pict_format(&conn);

    let pixmap = conn.generate_id().map_err(|e| e.to_string())?;
    conn.create_pixmap(32, pixmap, window, width as u16, height as u16)
        .map_err(|e| e.to_string())?;

    let gc = conn.generate_id().map_err(|e| e.to_string())?;
    conn.create_gc(gc, pixmap, &CreateGCAux::new())
        .map_err(|e| e.to_string())?;

    conn.map_window(window).map_err(|e| e.to_string())?;
    let _ = conn.set_input_focus(xproto::InputFocus::POINTER_ROOT, window, x11rb::CURRENT_TIME);
    let _ = conn.flush();

    let theme = Theme::detect();
    let cfg = load_config();
    let mut canvas = CanvasState::new(theme.accent);
    canvas.eraser_mode = cfg.eraser_mode;
    let ipc_listener = bind_listener().ok();

    let mut app = X11App {
        conn,
        window,
        pixmap,
        gc,
        width,
        height,
        argb_format_id,
        dot_cursor: None,
        cursor_dirty: true,
        passthrough: false,
        settings_open: false,
        erasing_instant: false,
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

    app.update_dot_cursor();
    app.draw();
    app.needs_redraw = false;

    while !app.exit {
        while let Some(event) = app.conn.poll_for_event().map_err(|e| e.to_string())? {
            app.handle_event(event);
        }

        app.poll_ipc();

        if app.cursor_dirty && !app.passthrough {
            app.update_dot_cursor();
            app.cursor_dirty = false;
        }

        if app.needs_redraw && app.last_draw.elapsed() >= Duration::from_millis(12) {
            app.draw();
            app.needs_redraw = false;
            app.last_draw = Instant::now();
        }

        let _ = app.conn.flush();
        std::thread::sleep(Duration::from_millis(4));
    }

    if let Some(c) = app.dot_cursor.take() {
        let _ = app.conn.free_cursor(c);
    }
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

fn query_argb32_pict_format(conn: &RustConnection) -> Option<u32> {
    let formats = render::query_pict_formats(conn).ok()?.reply().ok()?;
    for fmt in formats.formats {
        if fmt.type_ == PictType::DIRECT
            && fmt.depth == 32
            && fmt.direct.alpha_mask == 0xff
            && fmt.direct.red_mask == 0xff
            && fmt.direct.green_mask == 0xff
            && fmt.direct.blue_mask == 0xff
        {
            return Some(fmt.id);
        }
    }
    None
}

impl X11App {
    fn state_snapshot(&self) -> OverlayState {
        OverlayState {
            passthrough: self.passthrough,
            tool: self.canvas.tool,
            eraser_mode: self.canvas.eraser_mode,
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
                save_config(&LosaConfig { eraser_mode: m });
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            IpcCommand::ToggleEraserMode => {
                let m = self.canvas.eraser_mode.toggle();
                self.canvas.eraser_mode = m;
                save_config(&LosaConfig { eraser_mode: m });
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
        if !passthrough {
            let _ = self.conn.set_input_focus(
                xproto::InputFocus::POINTER_ROOT,
                self.window,
                x11rb::CURRENT_TIME,
            );
            self.cursor_dirty = true;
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

    fn update_dot_cursor(&mut self) {
        let Some(fmt_id) = self.argb_format_id else {
            return;
        };
        let mut pixmap = render_dot_cursor(
            CURSOR_SIZE,
            self.canvas.color,
            self.canvas.width,
            self.canvas.tool,
        );
        rgba_to_bgra_inplace(pixmap.data_mut());

        let Ok(pm) = self.conn.generate_id() else { return; };
        let Ok(gc) = self.conn.generate_id() else { return; };
        let Ok(pic) = self.conn.generate_id() else { return; };
        let Ok(cur) = self.conn.generate_id() else { return; };

        if self
            .conn
            .create_pixmap(32, pm, self.window, CURSOR_SIZE as u16, CURSOR_SIZE as u16)
            .is_err()
        {
            return;
        }
        let _ = self.conn.create_gc(gc, pm, &CreateGCAux::new());
        let _ = self.conn.put_image(
            ImageFormat::Z_PIXMAP,
            pm,
            gc,
            CURSOR_SIZE as u16,
            CURSOR_SIZE as u16,
            0,
            0,
            0,
            32,
            pixmap.data(),
        );
        let _ = render::create_picture(
            &self.conn,
            pic,
            pm,
            fmt_id,
            &render::CreatePictureAux::new(),
        );
        let hotspot = (CURSOR_SIZE / 2) as u16;
        if render::create_cursor(&self.conn, cur, pic, hotspot, hotspot).is_ok() {
            let _ = self.conn.change_window_attributes(
                self.window,
                &xproto::ChangeWindowAttributesAux::new().cursor(cur),
            );
            if let Some(old) = self.dot_cursor.replace(cur) {
                let _ = self.conn.free_cursor(old);
            }
        }
        let _ = render::free_picture(&self.conn, pic);
        let _ = self.conn.free_gc(gc);
        let _ = self.conn.free_pixmap(pm);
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

        let curr_active_rect = self.canvas.active_bounds(width, height);

        if full_damage {
            self.put_bgra_strips(0, 0, width, height, &self.committed_bgra);
        } else if let Some((px, py, pw, ph)) = curr_active_rect {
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
                self.canvas
                    .render_active_translated(&mut patch_pixmap, -(px as f32), -(py as f32));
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
            match union_rect(self.prev_active_rect, curr_active_rect) {
                Some(r) => r,
                None => (0, 0, width as i32, height as i32),
            }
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
            Event::ButtonPress(e) => {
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
                    3 => {
                        if self.canvas.undo() {
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                    }
                    4 if !self.passthrough => {
                        self.canvas.width = (self.canvas.width + 1.0).clamp(1.0, 32.0);
                        self.cursor_dirty = true;
                        self.needs_redraw = true;
                    }
                    5 if !self.passthrough => {
                        self.canvas.width = (self.canvas.width - 1.0).clamp(1.0, 32.0);
                        self.cursor_dirty = true;
                        self.needs_redraw = true;
                    }
                    _ => {}
                }
            }
            Event::MotionNotify(e) => {
                if !self.passthrough && self.drawing_button {
                    let (x, y) = (e.event_x as f32, e.event_y as f32);
                    if self.erasing_instant {
                        if self.canvas.erase_at(x, y) {
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                    } else if self.canvas.active.is_some() {
                        self.canvas.extend_stroke(x, y);
                        self.needs_redraw = true;
                    }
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
                // Standard evdev keycodes (+8 offset in X11)
                match e.detail {
                    9 | 23 => self.set_passthrough(!self.passthrough), // Esc, Tab
                    24 => self.exit = true,                             // q
                    10 => self.select_tool(Tool::Pen),                  // 1
                    11 => self.select_tool(Tool::Highlighter),          // 2
                    12 => self.select_tool(Tool::Arrow),                // 3
                    13 => self.select_tool(Tool::Line),                 // 4
                    14 => self.select_tool(Tool::Rect),                 // 5
                    15 => self.select_tool(Tool::Circle),               // 6
                    16 => self.select_tool(Tool::Eraser),               // 7
                    34 | 20 => {
                        self.canvas.width = (self.canvas.width - 1.0).clamp(1.0, 32.0);
                        self.cursor_dirty = true;
                        self.needs_redraw = true;
                    }
                    35 | 21 => {
                        self.canvas.width = (self.canvas.width + 1.0).clamp(1.0, 32.0);
                        self.cursor_dirty = true;
                        self.needs_redraw = true;
                    }
                    30 => {
                        if self.canvas.undo() {
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                    }
                    27 => {
                        if self.canvas.redo() {
                            self.committed_dirty = true;
                            self.needs_redraw = true;
                        }
                    }
                    54 | 119 => {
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
        self.cursor_dirty = true;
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
            HudAction::ToggleSettings => {
                self.settings_open = !self.settings_open;
                self.committed_dirty = true;
                self.needs_redraw = true;
            }
            HudAction::ToggleEraserMode => {
                let m = self.canvas.eraser_mode.toggle();
                self.canvas.eraser_mode = m;
                save_config(&LosaConfig { eraser_mode: m });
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
