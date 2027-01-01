#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("--noop-browser") => Ok(()),
        Some("mcp") => {
            space_app::init_logging(false, "mcp", true);
            space_app::run_mcp()
        }
        Some("--version" | "-V") => {
            println!("space-engine {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => space_app::background::run(),
    }
}
