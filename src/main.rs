mod canvas;
mod config;
mod ipc;
mod overlay;
mod theme;
mod tray;
mod tui;
mod x11_overlay;

use clap::{Parser, Subcommand, ValueEnum};

use crate::ipc::{send_command, IpcCommand};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Backend {
    Auto,
    Wayland,
    X11,
}

#[derive(Parser)]
#[command(
    name = "losa",
    version,
    about = "Losa (Liduma On Screen Annotator) — Fast Linux on-screen annotator (Wayland & X11) with macOS-style dot pointer and TUI"
)]
struct Cli {
    /// Display backend to use when launching the overlay
    #[arg(long, value_enum, default_value_t = Backend::Auto)]
    backend: Backend,

    /// Shortcut for --backend x11
    #[arg(long)]
    x11: bool,

    /// Shortcut for --backend wayland
    #[arg(long)]
    wayland: bool,

    /// Force Dark UI theme for HUD and TUI
    #[arg(long)]
    dark: bool,

    /// Force Light UI theme for HUD and TUI
    #[arg(long)]
    light: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Launch the interactive TUI controller and scratchpad
    Tui,
    /// Toggle between Draw mode and Click-Through (Passthrough) mode
    Toggle,
    /// Undo the last stroke on the running overlay
    Undo,
    /// Redo the last undone stroke on the running overlay
    Redo,
    /// Clear all annotations on the running overlay
    Clear,
    /// Print current status of the running overlay
    Status,
    /// Quit the running overlay
    Quit,
}

fn main() {
    let cli = Cli::parse();

    let theme_override = if cli.dark {
        Some(theme::ThemeMode::Dark)
    } else if cli.light {
        Some(theme::ThemeMode::Light)
    } else {
        None
    };

    let result = match cli.command {
        None => run_selected_overlay(&cli, theme_override),
        Some(Commands::Tui) => tui::run_tui(theme_override),
        Some(Commands::Toggle) => run_ipc_cmd(IpcCommand::TogglePassthrough),
        Some(Commands::Undo) => run_ipc_cmd(IpcCommand::Undo),
        Some(Commands::Redo) => run_ipc_cmd(IpcCommand::Redo),
        Some(Commands::Clear) => run_ipc_cmd(IpcCommand::Clear),
        Some(Commands::Status) => match send_command(&IpcCommand::GetState) {
            Ok(state) => {
                println!(
                    "Losa overlay: mode={}, tool={:?}, width={:.0}px, strokes={}, screen={}x{}",
                    if state.passthrough { "passthrough" } else { "draw" },
                    state.tool,
                    state.width,
                    state.stroke_count,
                    state.screen_size.0,
                    state.screen_size.1
                );
                Ok(())
            }
            Err(e) => Err(e),
        },
        Some(Commands::Quit) => run_ipc_cmd(IpcCommand::Quit),
    };

    if let Err(err) = result {
        eprintln!("losa: {err}");
        std::process::exit(1);
    }
}

fn run_selected_overlay(cli: &Cli, theme_override: Option<theme::ThemeMode>) -> Result<(), String> {
    let backend = if cli.x11 {
        Backend::X11
    } else if cli.wayland {
        Backend::Wayland
    } else {
        cli.backend
    };

    match backend {
        Backend::Wayland => overlay::run_overlay(theme_override),
        Backend::X11 => x11_overlay::run_x11_overlay(theme_override),
        Backend::Auto => {
            let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
            if session.eq_ignore_ascii_case("x11")
                || (std::env::var("WAYLAND_DISPLAY").is_err() && std::env::var("DISPLAY").is_ok())
            {
                x11_overlay::run_x11_overlay(theme_override)
            } else {
                overlay::run_overlay(theme_override)
            }
        }
    }
}

fn run_ipc_cmd(cmd: IpcCommand) -> Result<(), String> {
    send_command(&cmd).map(|_| ())
}
