use std::io;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, MouseButton,
    MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::canvas::{Canvas, Line as CanvasLine, Rectangle};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph};
use ratatui::{Frame, Terminal};

use crate::canvas::{Annotation, CanvasState, EraserMode, Tool};
use crate::config::{load_config, save_config, LosaConfig};
use crate::ipc::{send_command, IpcCommand, OverlayState};
use crate::theme::{Rgba, Theme, ThemeMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TuiTab {
    Remote,
    Scratchpad,
}

struct TuiApp {
    theme: Theme,
    tab: TuiTab,
    overlay_connected: bool,
    overlay_state: Option<OverlayState>,
    local_canvas: CanvasState,
    cursor_norm: (f32, f32),
    drawing_local: bool,
    status_msg: String,
    last_poll: Instant,
}

impl TuiApp {
    fn new(theme: Theme) -> Self {
        let mut local_canvas = CanvasState::new(theme.accent);
        local_canvas.eraser_mode = load_config().eraser_mode;
        let mut app = Self {
            theme,
            tab: TuiTab::Remote,
            overlay_connected: false,
            overlay_state: None,
            local_canvas,
            cursor_norm: (0.5, 0.5),
            drawing_local: false,
            status_msg: String::from("Ready — press 's' to start desktop overlay if not running"),
            last_poll: Instant::now() - Duration::from_secs(5),
        };
        app.refresh_overlay();
        app
    }

    fn refresh_overlay(&mut self) {
        match send_command(&IpcCommand::GetState) {
            Ok(state) => {
                self.overlay_connected = true;
                self.overlay_state = Some(state);
            }
            Err(_) => {
                self.overlay_connected = false;
                self.overlay_state = None;
            }
        }
        self.last_poll = Instant::now();
    }

    fn accent_color(&self) -> Color {
        Color::Rgb(self.theme.accent[0], self.theme.accent[1], self.theme.accent[2])
    }

    fn active_tool(&self) -> Tool {
        if self.tab == TuiTab::Remote {
            self.overlay_state
                .as_ref()
                .map(|s| s.tool)
                .unwrap_or(self.local_canvas.tool)
        } else {
            self.local_canvas.tool
        }
    }

    fn active_color(&self) -> Rgba {
        if self.tab == TuiTab::Remote {
            self.overlay_state
                .as_ref()
                .map(|s| s.color)
                .unwrap_or(self.local_canvas.color)
        } else {
            self.local_canvas.color
        }
    }

    fn active_width(&self) -> f32 {
        if self.tab == TuiTab::Remote {
            self.overlay_state
                .as_ref()
                .map(|s| s.width)
                .unwrap_or(self.local_canvas.width)
        } else {
            self.local_canvas.width
        }
    }

    fn active_eraser_mode(&self) -> EraserMode {
        if self.tab == TuiTab::Remote {
            self.overlay_state
                .as_ref()
                .map(|s| s.eraser_mode)
                .unwrap_or(self.local_canvas.eraser_mode)
        } else {
            self.local_canvas.eraser_mode
        }
    }

    fn send_or_local(&mut self, cmd: IpcCommand) {
        if self.tab == TuiTab::Remote && self.overlay_connected {
            match send_command(&cmd) {
                Ok(state) => {
                    self.overlay_state = Some(state);
                }
                Err(e) => {
                    self.overlay_connected = false;
                    self.status_msg = e;
                }
            }
        } else {
            match cmd {
                IpcCommand::SetTool(t) => self.local_canvas.tool = t,
                IpcCommand::SetColor(c) => self.local_canvas.color = c,
                IpcCommand::SetWidth(w) => self.local_canvas.width = w.clamp(1.0, 32.0),
                IpcCommand::SetEraserMode(m) => {
                    self.local_canvas.eraser_mode = m;
                    save_config(&LosaConfig {
                        eraser_mode: m,
                        theme_mode: self.theme.mode,
                    });
                }
                IpcCommand::ToggleEraserMode => {
                    let m = self.local_canvas.eraser_mode.toggle();
                    self.local_canvas.eraser_mode = m;
                    save_config(&LosaConfig {
                        eraser_mode: m,
                        theme_mode: self.theme.mode,
                    });
                }
                IpcCommand::SetThemeMode(tm) => {
                    self.theme = Theme::detect_with_mode(tm);
                    save_config(&LosaConfig {
                        eraser_mode: self.local_canvas.eraser_mode,
                        theme_mode: tm,
                    });
                }
                IpcCommand::CycleThemeMode => {
                    let tm = self.theme.mode.cycle();
                    self.theme = Theme::detect_with_mode(tm);
                    save_config(&LosaConfig {
                        eraser_mode: self.local_canvas.eraser_mode,
                        theme_mode: tm,
                    });
                }
                IpcCommand::Undo => {
                    self.local_canvas.undo();
                }
                IpcCommand::Redo => {
                    self.local_canvas.redo();
                }
                IpcCommand::Clear => {
                    self.local_canvas.clear();
                }
                _ => {}
            }
        }
    }

    fn launch_overlay(&mut self) {
        if self.overlay_connected {
            self.status_msg = "Overlay is already running".into();
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            self.status_msg = "Could not locate losa binary".into();
            return;
        };
        match Command::new(exe)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(_) => {
                self.status_msg = "Launched Losa desktop overlay".into();
                std::thread::sleep(Duration::from_millis(250));
                self.refresh_overlay();
            }
            Err(e) => {
                self.status_msg = format!("Failed to launch overlay: {e}");
            }
        }
    }
}

pub fn run_tui(theme_override: Option<ThemeMode>) -> Result<(), String> {
    enable_raw_mode().map_err(|e| format!("Terminal raw mode failed: {e}"))?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)
        .map_err(|e| format!("Terminal setup failed: {e}"))?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal =
        Terminal::new(backend).map_err(|e| format!("Ratatui terminal init failed: {e}"))?;

    let cfg = load_config();
    let theme = Theme::detect_with_mode(theme_override.unwrap_or(cfg.theme_mode));
    let mut app = TuiApp::new(theme);
    let mut canvas_area = Rect::default();

    let res = loop {
        if app.last_poll.elapsed() >= Duration::from_millis(250) {
            app.refresh_overlay();
        }

        if let Err(e) = terminal.draw(|f| {
            canvas_area = draw_ui(f, &app);
        }) {
            break Err(format!("TUI draw error: {e}"));
        }

        match event::poll(Duration::from_millis(40)) {
            Ok(true) => match event::read() {
                Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => {
                    match key.code {
                        KeyCode::Char('q') => break Ok(()),
                        KeyCode::Tab => {
                            app.tab = match app.tab {
                                TuiTab::Remote => TuiTab::Scratchpad,
                                TuiTab::Scratchpad => TuiTab::Remote,
                            };
                        }
                        KeyCode::Char('s') => app.launch_overlay(),
                        KeyCode::Char(' ') => app.send_or_local(IpcCommand::TogglePassthrough),
                        KeyCode::Char('1') => app.send_or_local(IpcCommand::SetTool(Tool::Pen)),
                        KeyCode::Char('2') => {
                            app.send_or_local(IpcCommand::SetTool(Tool::Highlighter))
                        }
                        KeyCode::Char('3') => app.send_or_local(IpcCommand::SetTool(Tool::Arrow)),
                        KeyCode::Char('4') => app.send_or_local(IpcCommand::SetTool(Tool::Line)),
                        KeyCode::Char('5') => app.send_or_local(IpcCommand::SetTool(Tool::Rect)),
                        KeyCode::Char('6') => app.send_or_local(IpcCommand::SetTool(Tool::Circle)),
                        KeyCode::Char('7') => app.send_or_local(IpcCommand::SetTool(Tool::Eraser)),
                        KeyCode::Char('[') | KeyCode::Char('-') => {
                            let w = (app.active_width() - 1.0).clamp(1.0, 32.0);
                            app.send_or_local(IpcCommand::SetWidth(w));
                        }
                        KeyCode::Char(']') | KeyCode::Char('+') | KeyCode::Char('=') => {
                            let w = (app.active_width() + 1.0).clamp(1.0, 32.0);
                            app.send_or_local(IpcCommand::SetWidth(w));
                        }
                        KeyCode::Char('u') => app.send_or_local(IpcCommand::Undo),
                        KeyCode::Char('r') => app.send_or_local(IpcCommand::Redo),
                        KeyCode::Char('c') => app.send_or_local(IpcCommand::Clear),
                        KeyCode::Char('e') => {
                            app.send_or_local(IpcCommand::ToggleEraserMode);
                            app.status_msg = format!("Eraser mode: {}", app.active_eraser_mode().label());
                        }
                        KeyCode::Char('t') => {
                            let next = app.theme.mode.cycle();
                            app.theme = Theme::detect_with_mode(next);
                            app.send_or_local(IpcCommand::SetThemeMode(next));
                            app.status_msg = format!("Theme: {}", app.theme.mode.label());
                        }
                        KeyCode::Char('x') if app.overlay_connected => {
                            let _ = send_command(&IpcCommand::Quit);
                            app.overlay_connected = false;
                            app.overlay_state = None;
                            app.status_msg = "Stopped desktop overlay".into();
                        }
                        KeyCode::Char(d) if ('!'..='(').contains(&d) => {}
                        KeyCode::F(n) if (1..=8).contains(&n) => {
                            if let Some(&col) = app.theme.palette.get((n - 1) as usize) {
                                app.send_or_local(IpcCommand::SetColor(col));
                            }
                        }
                        _ => {}
                    }
                }
                Ok(Event::Mouse(m)) if app.tab == TuiTab::Scratchpad => {
                    if m.column >= canvas_area.x
                        && m.column < canvas_area.x + canvas_area.width
                        && m.row >= canvas_area.y
                        && m.row < canvas_area.y + canvas_area.height
                    {
                        let nx = (m.column - canvas_area.x) as f32
                            / canvas_area.width.max(1) as f32;
                        let ny =
                            (m.row - canvas_area.y) as f32 / canvas_area.height.max(1) as f32;
                        app.cursor_norm = (nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0));
                        match m.kind {
                            MouseEventKind::Down(MouseButton::Left) => {
                                app.drawing_local = true;
                                if app.local_canvas.tool == Tool::Eraser
                                    && app.local_canvas.eraser_mode == EraserMode::Instant
                                {
                                    app.local_canvas.erase_at(nx * 100.0, (1.0 - ny) * 100.0);
                                } else {
                                    app.local_canvas.begin_stroke(nx * 100.0, (1.0 - ny) * 100.0);
                                }
                            }
                            MouseEventKind::Drag(MouseButton::Left) if app.drawing_local => {
                                if app.local_canvas.tool == Tool::Eraser
                                    && app.local_canvas.eraser_mode == EraserMode::Instant
                                {
                                    app.local_canvas.erase_at(nx * 100.0, (1.0 - ny) * 100.0);
                                } else {
                                    app.local_canvas.extend_stroke(nx * 100.0, (1.0 - ny) * 100.0);
                                }
                            }
                            MouseEventKind::Up(MouseButton::Left) => {
                                app.drawing_local = false;
                                app.local_canvas.end_stroke();
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            },
            Ok(false) => {}
            Err(e) => break Err(format!("Event poll error: {e}")),
        }
    };

    let _ = disable_raw_mode();
    let _ = execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    );
    let _ = terminal.show_cursor();
    res
}

fn draw_ui(f: &mut Frame, app: &TuiApp) -> Rect {
    let accent = app.accent_color();
    let base_style = if app.theme.is_dark {
        Style::default().bg(Color::Rgb(20, 21, 26)).fg(Color::Rgb(240, 240, 245))
    } else {
        Style::default().bg(Color::Rgb(245, 245, 248)).fg(Color::Rgb(24, 24, 28))
    };
    f.render_widget(Block::default().style(base_style), f.area());

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(10),
            Constraint::Length(3),
        ])
        .split(f.area());

    // Header
    let mode_text = if app.tab == TuiTab::Remote {
        if let Some(st) = &app.overlay_state {
            if st.passthrough {
                "PASSTHROUGH"
            } else {
                "DRAWING"
            }
        } else {
            "DISCONNECTED"
        }
    } else {
        "TUI SCRATCHPAD"
    };

    let header = Paragraph::new(Line::from(vec![
        Span::styled(
            " LOSA ",
            Style::default().bg(accent).fg(Color::Black).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" Liduma On Screen Annotator  │  Theme: "),
        Span::styled(
            format!("{} ({})", app.theme.accent_hex(), app.theme.mode.label()),
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ),
        Span::raw("  │  View: "),
        Span::styled(
            if app.tab == TuiTab::Remote {
                "[Desktop Overlay]"
            } else {
                "[TUI Scratchpad]"
            },
            Style::default().fg(accent),
        ),
        Span::raw("  │  State: "),
        Span::styled(mode_text, Style::default().fg(accent).add_modifier(Modifier::BOLD)),
        Span::raw("  │  Eraser: "),
        Span::styled(app.active_eraser_mode().label(), Style::default().fg(accent).add_modifier(Modifier::BOLD)),
    ]))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(accent)),
    );
    f.render_widget(header, chunks[0]);

    // Body: Left sidebar (tools & colors) + Right canvas preview/scratchpad
    let body = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(28), Constraint::Min(20)])
        .split(chunks[1]);

    let left = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(10), Constraint::Min(6)])
        .split(body[0]);

    let active_tool = app.active_tool();
    let tool_icon = |t: Tool| match t {
        Tool::Pen => "✎",
        Tool::Highlighter => "🖍",
        Tool::Arrow => "↗",
        Tool::Line => "╱",
        Tool::Rect => "□",
        Tool::Circle => "○",
        Tool::Eraser => "⌫",
    };
    let tool_items: Vec<ListItem> = Tool::ALL
        .iter()
        .enumerate()
        .map(|(i, &t)| {
            let marker = if t == active_tool { "● " } else { "  " };
            let style = if t == active_tool {
                Style::default().fg(accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            ListItem::new(format!("{marker}[{}] {} {}", i + 1, tool_icon(t), t.label())).style(style)
        })
        .collect();
    let tools_list = List::new(tool_items).block(
        Block::default()
            .title(" Tools ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(accent)),
    );
    f.render_widget(tools_list, left[0]);

    let active_col = app.active_color();
    let color_names = ["System Accent", "Red", "Green", "Blue", "Yellow", "Purple", "White", "Dark"];
    let color_items: Vec<ListItem> = app
        .theme
        .palette
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let sel = c == active_col;
            let swatch = Color::Rgb(c[0], c[1], c[2]);
            ListItem::new(Line::from(vec![
                Span::raw(if sel { "▸ " } else { "  " }),
                Span::styled("██ ", Style::default().fg(swatch)),
                Span::raw(format!("F{} {}", i + 1, color_names.get(i).unwrap_or(&"Color"))),
            ]))
        })
        .collect();
    let colors_list = List::new(color_items).block(
        Block::default()
            .title(format!(" Palette (Width: {:.0}px) ", app.active_width()))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(accent)),
    );
    f.render_widget(colors_list, left[1]);

    // Canvas widget (live overlay preview or interactive TUI scratchpad)
    let (strokes_to_draw, x_max, y_max, flip_y): (Vec<Annotation>, f64, f64, bool) =
        if app.tab == TuiTab::Remote {
            if let Some(st) = &app.overlay_state {
                (
                    st.strokes.clone(),
                    st.screen_size.0.max(1) as f64,
                    st.screen_size.1.max(1) as f64,
                    true,
                )
            } else {
                (Vec::new(), 100.0, 100.0, false)
            }
        } else {
            let mut v = app.local_canvas.strokes.clone();
            if let Some(a) = &app.local_canvas.active {
                v.push(a.clone());
            }
            (v, 100.0, 100.0, false)
        };

    let canvas_title = if app.tab == TuiTab::Remote {
        if app.overlay_connected {
            format!(
                " Live Desktop Preview ({} strokes) ",
                app.overlay_state.as_ref().map(|s| s.stroke_count).unwrap_or(0)
            )
        } else {
            " Overlay Not Running (press 's' to launch, or Tab for Scratchpad) ".to_string()
        }
    } else {
        " TUI Scratchpad (Drag mouse to draw, Tab for Desktop) ".to_string()
    };

    let canvas_widget = Canvas::default()
        .block(
            Block::default()
                .title(canvas_title)
                .borders(Borders::ALL)
                .border_style(Style::default().fg(accent)),
        )
        .x_bounds([0.0, x_max])
        .y_bounds([0.0, y_max])
        .paint(move |ctx| {
            for ann in &strokes_to_draw {
                let col = Color::Rgb(ann.color[0], ann.color[1], ann.color[2]);
                let map_y = |py: f32| if flip_y { y_max - py as f64 } else { py as f64 };
                match ann.tool {
                    Tool::Rect if ann.points.len() >= 2 => {
                        let p0 = ann.points[0];
                        let p1 = *ann.points.last().unwrap();
                        let rx = p0.x.min(p1.x) as f64;
                        let ry = map_y(p0.y.max(p1.y));
                        let rw = (p0.x - p1.x).abs() as f64;
                        let rh = (p0.y - p1.y).abs() as f64;
                        ctx.draw(&Rectangle {
                            x: rx,
                            y: ry,
                            width: rw,
                            height: rh,
                            color: col,
                        });
                    }
                    _ => {
                        for win in ann.points.windows(2) {
                            ctx.draw(&CanvasLine {
                                x1: win[0].x as f64,
                                y1: map_y(win[0].y),
                                x2: win[1].x as f64,
                                y2: map_y(win[1].y),
                                color: col,
                            });
                        }
                    }
                }
            }
        });
    f.render_widget(canvas_widget, body[1]);

    // Footer keybindings
    let footer = Paragraph::new(Line::from(vec![
        Span::styled(" Space", Style::default().fg(accent).add_modifier(Modifier::BOLD)),
        Span::raw(": Draw/Pass  "),
        Span::styled("Tab", Style::default().fg(accent).add_modifier(Modifier::BOLD)),
        Span::raw(": Switch View  "),
        Span::styled("1-7", Style::default().fg(accent).add_modifier(Modifier::BOLD)),
        Span::raw(": Tool  "),
        Span::styled("[/]", Style::default().fg(accent).add_modifier(Modifier::BOLD)),
        Span::raw(": Size  "),
        Span::styled("u/r/c", Style::default().fg(accent).add_modifier(Modifier::BOLD)),
        Span::raw(": Undo/Redo/Clr  "),
        Span::styled("e", Style::default().fg(accent).add_modifier(Modifier::BOLD)),
        Span::raw(": Eraser  "),
        Span::styled("t", Style::default().fg(accent).add_modifier(Modifier::BOLD)),
        Span::raw(": Theme  "),
        Span::styled("s/x", Style::default().fg(accent).add_modifier(Modifier::BOLD)),
        Span::raw(": Start/Stop  "),
        Span::styled("q", Style::default().fg(accent).add_modifier(Modifier::BOLD)),
        Span::raw(": Quit"),
    ]))
    .block(
        Block::default()
            .title(format!(" {} ", app.status_msg))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(accent)),
    );
    f.render_widget(footer, chunks[2]);

    body[1]
}
