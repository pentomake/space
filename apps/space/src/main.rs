#![cfg_attr(windows, windows_subsystem = "windows")]

mod daemon;
mod update_cli;

use clap::{Parser, Subcommand};
use space_app::{engine_config_from_env, paths};

#[derive(Parser)]
#[command(name = "space", version, about = "Native controller for coding agents")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    #[arg(value_name = "URL")]
    open_url: Option<String>,
    #[cfg(windows)]
    #[arg(long, hide = true)]
    wait_for_exit: Option<u32>,
}

#[derive(Subcommand)]
enum Command {
    Headless,

    #[command(hide = true)]
    Engine,
    #[cfg(target_os = "linux")]
    Appshot,

    Mcp,

    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },

    Update {
        #[arg(long)]
        check: bool,
    },
}

#[derive(Subcommand)]
enum DaemonCommand {
    Install,

    Uninstall,

    Start,

    Stop,

    Restart,

    Status,
}

fn main() -> anyhow::Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--noop-browser")) {
        return Ok(());
    }
    #[cfg(windows)]
    attach_parent_console();
    let cli = Cli::parse();
    #[cfg(windows)]
    if let Some(pid) = cli.wait_for_exit {
        space_update::windows::wait_for_exit(pid)?;
    } else if matches!(
        &cli.command,
        None | Some(Command::Headless) | Some(Command::Engine)
    ) {
        space_update::windows::cleanup_previous_image();
    }
    let long_running = matches!(&cli.command, None | Some(Command::Headless));
    let mode = if cli.command.is_some() {
        "headless"
    } else {
        "headed"
    };

    if !matches!(&cli.command, Some(Command::Engine)) {
        space_app::init_logging(
            long_running,
            mode,
            matches!(&cli.command, Some(Command::Mcp)),
        );
    }
    if long_running {
        space_app::long_running_setup();
    }

    match cli.command {
        Some(Command::Headless) => {
            let runtime = tokio::runtime::Runtime::new()?;
            runtime.block_on(async {
                let engine = space_engine::Engine::new(engine_config_from_env());
                engine.run().await
            })
        }
        Some(Command::Mcp) => space_app::run_mcp(),
        Some(Command::Engine) => space_app::background::run(),
        #[cfg(target_os = "linux")]
        Some(Command::Appshot) => {
            space_ui::appshots::request_running_appshot(&engine_config_from_env().data_dir)
                .map_err(anyhow::Error::msg)
        }
        Some(Command::Update { check }) => {
            let runtime = tokio::runtime::Runtime::new()?;
            runtime.block_on(update_cli::update(check))
        }
        Some(Command::Daemon { command }) => match command {
            DaemonCommand::Install => daemon::install(&engine_config_from_env().data_dir),
            DaemonCommand::Uninstall => daemon::uninstall(),
            DaemonCommand::Start => daemon::start(),
            DaemonCommand::Stop => daemon::stop(),
            DaemonCommand::Restart => daemon::restart(),
            DaemonCommand::Status => daemon::status(),
        },
        None => {
            space_ui::run_app(space_ui::UiConfig {
                data_dir: paths::data_dir(),
                ipc_port: std::env::var("SPACE_IPC_PORT")
                    .ok()
                    .and_then(|p| p.parse().ok())
                    .unwrap_or(27654),
                default_harness: space_ui::HarnessId::ClaudeCode,
                initial_url: cli.open_url,
            });
            Ok(())
        }
    }
}

#[cfg(windows)]
fn attach_parent_console() {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
        STD_OUTPUT_HANDLE, SetStdHandle,
    };

    unsafe {
        let saved = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
            .map(|id| (id, GetStdHandle(id)));
        if AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
            for (id, handle) in saved {
                if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                    SetStdHandle(id, handle);
                }
            }
        }
    }
}
