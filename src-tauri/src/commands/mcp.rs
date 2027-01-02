//! MCP (Model Context Protocol) management commands.
//!
//! Provides Tauri commands for listing, connecting, and disconnecting
//! MCP servers. Servers are persisted in `mcp_servers.json` in the
//! app config directory.

use std::sync::Arc;
use tauri::{Manager, State};

static CONFIG: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
use crate::mcp::McpServerConfig;
use crate::mcp::client::McpRegistry;

/// Status info for a single MCP server.
#[derive(serde::Serialize, Clone)]
pub struct McpServerStatus {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub enabled: bool,
    pub connected: bool,
    pub project: Option<String>,
    pub tool_count: usize,
}

/// List all configured MCP servers (from mcp_servers.json) with connection status.
#[tauri::command]
pub async fn list_mcp_servers(
    app: tauri::AppHandle,
    mcp_registry: State<'_, Arc<McpRegistry>>,
) -> Result<Vec<McpServerStatus>, String> {
    let config_path = app.path().app_config_dir().map_err(|e| e.to_string())?;
    let servers_path = config_path.join("mcp_servers.json");

    let configs = load(&servers_path)?;
    let connected = mcp_registry.list_connected_servers().await;

    let mut statuses = Vec::new();
    for cfg in configs {
        let is_connected = connected.contains(&cfg.name);
        let tool_count = if is_connected {
            mcp_registry.tool_count_for_server(&cfg.name).await
        } else {
            0
        };

        statuses.push(McpServerStatus {
            name: cfg.name,
            project: cfg.project,
            command: cfg.command,
            args: cfg.args,
            enabled: cfg.enabled,
            connected: is_connected,
            tool_count,
        });
    }
    Ok(statuses)
}

/// Connect to an MCP server: save config, spawn process, discover tools.
#[tauri::command]
pub async fn connect_mcp_server(
    app: tauri::AppHandle,
    mcp_registry: State<'_, Arc<McpRegistry>>,
    config: McpServerConfig,
) -> Result<usize, String> {
    let server_name = config.name.clone();

    let _guard = CONFIG.lock().await;
    let path = app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join("mcp_servers.json");
    let mut configs = load(&path)?;
    if configs
        .iter()
        .any(|c| c.name == server_name && c.project != config.project)
    {
        return Err("不能覆盖其他作用域的 MCP 服务".into());
    }
    let tool_count = mcp_registry.connect(config.clone()).await?;
    configs.retain(|c| c.name != server_name);
    configs.push(config);
    if let Err(e) = save(&path, &configs) {
        let _ = mcp_registry.disconnect(&server_name).await;
        return Err(e);
    }
    Ok(tool_count)
}

/// Disconnect from an MCP server and remove all its tools.
#[tauri::command]
pub async fn disconnect_mcp_server(
    app: tauri::AppHandle,
    mcp_registry: State<'_, Arc<McpRegistry>>,
    server_name: String,
) -> Result<usize, String> {
    let _guard = CONFIG.lock().await;
    let path = app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join("mcp_servers.json");
    let mut configs = load(&path)?;
    configs.retain(|c| c.name != server_name);
    save(&path, &configs)?;
    if mcp_registry.is_connected(&server_name).await {
        mcp_registry.disconnect(&server_name).await
    } else {
        Ok(0)
    }
}
fn load(path: &std::path::Path) -> Result<Vec<McpServerConfig>, String> {
    match std::fs::read(path) {
        Ok(raw) => serde_json::from_slice(&raw).map_err(|_| "MCP 配置损坏，已停止写入".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.to_string()),
    }
}
fn save(path: &std::path::Path, configs: &[McpServerConfig]) -> Result<(), String> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("MCP 配置路径无效")?)
        .map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(&mut file, configs).map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}
