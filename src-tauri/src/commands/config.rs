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
    mut settings: AppSettings,
) -> Result<(), String> {
    settings.tool_hooks.validate()?;
    let manager = state.manager.write().await;
    preserve_key(&mut settings, manager.get_settings().await);
    if settings.chat_endpoint().0.is_some() {
        settings.chat_engine(4096)?;
    }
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

// get_settings omits the plaintext key. An untouched field must survive a save.
fn preserve_key(settings: &mut AppSettings, current: AppSettings) {
    if settings.llm_provider == current.llm_provider
        && settings.api_key.is_empty()
        && settings.api_key_encrypted.is_some()
        && settings.api_key_encrypted == current.api_key_encrypted
    {
        settings.api_key = current.api_key;
    }
}

#[tauri::command]
pub async fn probe_model(
    state: State<'_, ConfigState>,
    mut settings: AppSettings,
) -> Result<serde_json::Value, String> {
    let current = state.manager.read().await.get_settings().await;
    preserve_key(&mut settings, current);
    settings.chat_engine(256)?.probe().await
}

#[tauri::command]
pub fn validate_tool_hooks(
    rules: neocoder_headless::hooks::Rules,
) -> Result<neocoder_headless::hooks::Rules, String> {
    rules.validate()?;
    Ok(rules)
}

#[tauri::command]
pub fn preview_project_rules(
    project: String,
    targets: Vec<String>,
    sandbox: crate::sandbox::SandboxConfig,
) -> Result<neocoder_headless::rules::Preview, String> {
    let policy = crate::sandbox::SandboxChecker::new(sandbox, None);
    let root = Some(project.as_str());
    neocoder_headless::rules::discover(project.as_ref(), &targets, |path| {
        policy.check_path(path, root, false).is_ok()
            && policy
                .authorize_tool("read_file", &serde_json::json!({"path":path}), root)
                .is_ok()
    })
}

pub(crate) fn project_instructions(
    settings: &AppSettings,
    project: Option<&str>,
    targets: &[String],
) -> Option<String> {
    if settings.project_rules.is_empty() {
        return None;
    }
    let project = project?;
    let root = std::path::Path::new(project).canonicalize().ok()?;
    let grant = settings
        .project_rules
        .iter()
        .find(|g| Some(g.root.as_str()) == root.to_str())?;
    let preview = preview_project_rules(project.into(), targets.to_vec(), settings.sandbox.clone())
        .or_else(|_| preview_project_rules(project.into(), vec![], settings.sandbox.clone()))
        .ok()?;
    let prompt = preview.prompt(grant);
    (!prompt.is_empty()).then_some(prompt)
}

#[cfg(test)]
mod rule_tests {
    use super::*;
    #[test]
    fn project_grants_are_local_and_rechecked_on_each_message() {
        let repo = tempfile::tempdir().unwrap();
        let project = repo.path().to_str().unwrap();
        let file = repo.path().join("AGENTS.md");
        std::fs::write(&file, "approved text").unwrap();
        let mut settings = AppSettings::default();
        assert!(project_instructions(&settings, Some(project), &[]).is_none());
        let preview =
            preview_project_rules(project.into(), vec![], settings.sandbox.clone()).unwrap();
        settings
            .project_rules
            .push(neocoder_headless::rules::Grants {
                root: preview.root,
                approved: preview
                    .files
                    .into_iter()
                    .map(|f| (f.path, f.sha256))
                    .collect(),
            });
        let prompt = project_instructions(&settings, Some(project), &[]).unwrap();
        assert!(prompt.contains("approved text"));
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("AGENTS.md"), "approved text").unwrap();
        assert!(project_instructions(&settings, other.path().to_str(), &[]).is_none());
        std::fs::write(&file, "modified").unwrap();
        assert!(project_instructions(&settings, Some(project), &[]).is_none());
    }
}
