use std::process::{Command, Stdio};

use ksni::menu::{MenuItem, StandardItem, SubMenu};
use ksni::{Icon, Tray, TrayService};

use crate::canvas::Tool;
use crate::ipc::{send_command, IpcCommand};

pub struct LosaTray {
    icon_pixmap: Vec<Icon>,
}

impl LosaTray {
    fn new() -> Self {
        let icon_pixmap = load_embedded_tray_icon().into_iter().collect();
        Self { icon_pixmap }
    }
}

impl Tray for LosaTray {
    fn id(&self) -> String {
        "losa".to_string()
    }

    fn title(&self) -> String {
        "Losa — Liduma On Screen Annotator".to_string()
    }

    fn icon_name(&self) -> String {
        "losa".to_string()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icon_pixmap.clone()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = send_command(&IpcCommand::TogglePassthrough);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            MenuItem::Standard(StandardItem {
                label: "Toggle Draw / Passthrough".to_string(),
                activate: Box::new(|_| {
                    let _ = send_command(&IpcCommand::TogglePassthrough);
                }),
                ..Default::default()
            }),
            MenuItem::Standard(StandardItem {
                label: "Show / Hide HUD".to_string(),
                activate: Box::new(|_| {
                    let _ = send_command(&IpcCommand::ToggleHud);
                }),
                ..Default::default()
            }),
            MenuItem::Standard(StandardItem {
                label: "Toggle Cursor Dot".to_string(),
                activate: Box::new(|_| {
                    let _ = send_command(&IpcCommand::ToggleCursorDot);
                }),
                ..Default::default()
            }),
            MenuItem::Standard(StandardItem {
                label: "Open Settings".to_string(),
                activate: Box::new(|_| {
                    let _ = send_command(&IpcCommand::SetSettingsOpen(true));
                }),
                ..Default::default()
            }),
            MenuItem::Separator,
            MenuItem::SubMenu(SubMenu {
                label: "Tools".to_string(),
                submenu: Tool::ALL
                    .iter()
                    .map(|&tool| {
                        MenuItem::Standard(StandardItem {
                            label: tool.label().to_string(),
                            activate: Box::new(move |_| {
                                let _ = send_command(&IpcCommand::SetTool(tool));
                            }),
                            ..Default::default()
                        })
                    })
                    .collect(),
                ..Default::default()
            }),
            MenuItem::Standard(StandardItem {
                label: "Undo".to_string(),
                activate: Box::new(|_| {
                    let _ = send_command(&IpcCommand::Undo);
                }),
                ..Default::default()
            }),
            MenuItem::Standard(StandardItem {
                label: "Redo".to_string(),
                activate: Box::new(|_| {
                    let _ = send_command(&IpcCommand::Redo);
                }),
                ..Default::default()
            }),
            MenuItem::Standard(StandardItem {
                label: "Clear Canvas".to_string(),
                activate: Box::new(|_| {
                    let _ = send_command(&IpcCommand::Clear);
                }),
                ..Default::default()
            }),
            MenuItem::Separator,
            MenuItem::SubMenu(SubMenu {
                label: "Settings".to_string(),
                submenu: vec![
                    MenuItem::Standard(StandardItem {
                        label: "Toggle Eraser Mode (Instant / Pixel)".to_string(),
                        activate: Box::new(|_| {
                            let _ = send_command(&IpcCommand::ToggleEraserMode);
                        }),
                        ..Default::default()
                    }),
                    MenuItem::Standard(StandardItem {
                        label: "Cycle Theme (Auto / Dark / Light)".to_string(),
                        activate: Box::new(|_| {
                            let _ = send_command(&IpcCommand::CycleThemeMode);
                        }),
                        ..Default::default()
                    }),
                ],
                ..Default::default()
            }),
            MenuItem::Standard(StandardItem {
                label: "Open TUI Controller".to_string(),
                activate: Box::new(|_| {
                    if let Ok(exe) = std::env::current_exe() {
                        let _ = Command::new(exe)
                            .arg("tui")
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .spawn();
                    }
                }),
                ..Default::default()
            }),
            MenuItem::Separator,
            MenuItem::Standard(StandardItem {
                label: "Quit Losa".to_string(),
                activate: Box::new(|_| {
                    let _ = send_command(&IpcCommand::Quit);
                }),
                ..Default::default()
            }),
        ]
    }
}

/// Spawn the StatusNotifierItem (System Tray) service on a background thread.
pub fn spawn_tray() -> ksni::Handle<LosaTray> {
    let service = TrayService::new(LosaTray::new());
    let handle = service.handle();
    service.spawn();
    handle
}

fn load_embedded_tray_icon() -> Option<Icon> {
    // 64x64 RGBA PNG embedded at compile time -> ARGB32 network byte order for StatusNotifierItem
    let png_bytes = include_bytes!("../assets/losa-logo.png");
    let decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..info.buffer_size()];

    // Downsample or convert 16-bit/8-bit RGBA to 8-bit ARGB32 (big-endian: A, R, G, B)
    let w = info.width as usize;
    let h = info.height as usize;
    let bpp = if info.bit_depth == png::BitDepth::Sixteen { 8 } else { 4 };
    let step = (w / 64).max(1);
    let out_w = w / step;
    let out_h = h / step;
    let mut argb = Vec::with_capacity(out_w * out_h * 4);

    for y in (0..out_h * step).step_by(step) {
        for x in (0..out_w * step).step_by(step) {
            let idx = (y * w + x) * bpp;
            if idx + bpp <= bytes.len() {
                let (r, g, b, a) = if bpp == 8 {
                    (bytes[idx], bytes[idx + 2], bytes[idx + 4], bytes[idx + 6])
                } else {
                    (bytes[idx], bytes[idx + 1], bytes[idx + 2], bytes[idx + 3])
                };
                argb.push(a);
                argb.push(r);
                argb.push(g);
                argb.push(b);
            }
        }
    }

    Some(Icon {
        width: out_w as i32,
        height: out_h as i32,
        data: argb,
    })
}
