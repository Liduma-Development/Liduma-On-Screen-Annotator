mod canvas;
mod ipc;
mod overlay;
mod theme;
mod tui;

use clap::{Parser, Subcommand};

use crate::ipc::{send_command, IpcCommand};

#[derive(Parser)]
#[command(
    name = "losa",
    version,
    about = "Losa (Liduma On Screen Annotator) — Fast Linux Wayland on-screen annotator with macOS-style dot pointer and TUI"
)]
struct Cli {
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

    let result = match cli.command {
        None => overlay::run_overlay(),
        Some(Commands::Tui) => tui::run_tui(),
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

fn run_ipc_cmd(cmd: IpcCommand) -> Result<(), String> {
    send_command(&cmd).map(|_| ())
}
