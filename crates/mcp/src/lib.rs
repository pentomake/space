mod jsonrpc;
mod space;
mod tools;
mod transcript;

pub use jsonrpc::serve_stdio;
pub use space::{Origin, Space};
pub use tools::{ToolDef, Tools};
pub use transcript::{RenderOptions, RenderedMessage, render_entries};

#[derive(Debug, Clone)]
pub struct McpConfig {
    pub ipc_port: u16,

    pub data_dir: Option<std::path::PathBuf>,

    pub origin: Origin,
}

impl McpConfig {
    pub fn from_env() -> Self {
        let ipc_port = std::env::var("SPACE_IPC_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(27654);
        Self {
            ipc_port,
            data_dir: std::env::var_os("SPACE_DATA_DIR")
                .filter(|dir| !dir.is_empty())
                .map(std::path::PathBuf::from),
            origin: Origin::from_env(),
        }
    }
}

pub async fn run(config: McpConfig) -> anyhow::Result<()> {
    let space = Space::new(config.ipc_port, config.data_dir, config.origin);
    let tools = Tools::new(std::sync::Arc::new(space));
    serve_stdio(std::sync::Arc::new(tools)).await
}
