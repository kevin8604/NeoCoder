use crate::config::{AppSettings, ConfigManager};
use std::sync::Arc;
use tauri::{Manager, State};
use tokio::sync::RwLock;

pub struct ConfigState {
    pub manager: Arc<RwLock<ConfigManager>>,
}

#[tauri::command]
pub async fn get_settings(state: State<'_, ConfigState>) -> Result<AppSettings, String> {
    let manager = state.manager.read().await;
    Ok(manager.get_settings().await)
}

#[tauri::command]
pub async fn update_settings(
    state: State<'_, ConfigState>,
    settings: AppSettings,
) -> Result<(), String> {
    let manager = state.manager.write().await;
    manager.update_settings(settings).await
}

/// 读取最近 N 行日志（默认 200 行）
#[tauri::command]
pub async fn get_app_logs(app: tauri::AppHandle, lines: Option<usize>) -> Result<String, String> {
    let app_data = app.path().app_config_dir().unwrap_or_else(|_| {
        std::env::current_dir()
            .unwrap_or_default()
            .join(".neocoder")
    });
    let content = crate::logging::read_recent_logs(&app_data, lines.unwrap_or(200));
    Ok(content)
}

/// 获取日志文件路径
#[tauri::command]
pub async fn get_log_path(app: tauri::AppHandle) -> Result<String, String> {
    let app_data = app.path().app_config_dir().unwrap_or_else(|_| {
        std::env::current_dir()
            .unwrap_or_default()
            .join(".neocoder")
    });
    Ok(crate::logging::log_file_path(&app_data)
        .to_string_lossy()
        .to_string())
}

#[tauri::command]
pub fn test_agent_permission(
    sandbox: crate::sandbox::SandboxConfig,
    project: Option<String>,
    operation: String,
    target: String,
) -> Result<String, String> {
    let policy = crate::sandbox::SandboxChecker::new(sandbox, None);
    let root = project.as_deref().filter(|s| !s.is_empty());
    if target.trim().is_empty() || target.len() > 2048 {
        return Err("请输入有效的检查目标".into());
    }
    let confirm = match operation.as_str() {
        "read" | "write" => {
            let write = operation == "write";
            let path = crate::fs_service::FileService::resolve(root, &target);
            policy.check_path(&path, root, write)?;
            if path.exists() {
                policy.check_file_size(&path)?;
            }
            write && policy.requires_path_confirmation(&path, root).is_some()
        }
        "command" => {
            policy.check_command(&target)?;
            policy.requires_command_confirmation(&target).is_some()
        }
        "url" => {
            policy.check_url(&target)?;
            false
        }
        _ => return Err("未知权限类型".into()),
    };
    Ok(if confirm { "需确认" } else { "沙箱允许" }.to_owned())
}
