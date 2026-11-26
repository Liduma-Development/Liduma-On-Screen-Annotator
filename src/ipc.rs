use std::env;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::canvas::{Annotation, EraserMode, Tool};
use crate::theme::{Rgba, ThemeMode};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum IpcCommand {
    Ping,
    GetState,
    TogglePassthrough,
    SetPassthrough(bool),
    SetTool(Tool),
    SetColor(Rgba),
    SetWidth(f32),
    SetEraserMode(EraserMode),
    ToggleEraserMode,
    SetThemeMode(ThemeMode),
    CycleThemeMode,
    ToggleCursorDot,
    ToggleHud,
    SetSettingsOpen(bool),
    Undo,
    Redo,
    Clear,
    Quit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayState {
    pub passthrough: bool,
    pub tool: Tool,
    pub eraser_mode: EraserMode,
    pub theme_mode: ThemeMode,
    pub show_cursor_dot: bool,
    pub hide_hud: bool,
    pub settings_open: bool,
    pub color: Rgba,
    pub width: f32,
    pub stroke_count: usize,
    pub redo_count: usize,
    pub screen_size: (u32, u32),
    pub strokes: Vec<Annotation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum IpcResponse {
    Ok(OverlayState),
    Error(String),
}

pub fn socket_path() -> PathBuf {
    if let Ok(runtime) = env::var("XDG_RUNTIME_DIR") {
        PathBuf::from(runtime).join("losa.sock")
    } else {
        PathBuf::from("/tmp/losa.sock")
    }
}

pub fn bind_listener() -> std::io::Result<UnixListener> {
    let path = socket_path();
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    let listener = UnixListener::bind(&path)?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

pub fn send_command(cmd: &IpcCommand) -> Result<OverlayState, String> {
    let path = socket_path();
    let mut stream = UnixStream::connect(&path)
        .map_err(|e| format!("Could not connect to Losa overlay ({}): {}", path.display(), e))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(800)));

    let mut line = serde_json::to_string(cmd).map_err(|e| e.to_string())?;
    line.push('\n');
    stream.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader.read_line(&mut resp_line).map_err(|e| e.to_string())?;
    let resp: IpcResponse = serde_json::from_str(resp_line.trim()).map_err(|e| e.to_string())?;
    match resp {
        IpcResponse::Ok(state) => Ok(state),
        IpcResponse::Error(err) => Err(err),
    }
}
