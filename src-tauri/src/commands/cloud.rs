//! One lifecycle for desktop and model-delegated background tasks.
use crate::agent::AgentInstance;
use crate::agent::cloud::{
    CloudTask, CloudTaskManager, CloudTaskStatus, PrConfig, TaskId, create_github_pr,
};
use crate::commands::chat::{ChatState, RunningAgentSessions};
use crate::config::AppSettings;
use std::sync::{Arc, atomic::Ordering};
use tauri::{Emitter, Manager, State};
use tokio::sync::RwLock;

#[derive(serde::Deserialize)]
pub struct StartCloudAgentParams {
    pub message: String,
    pub session_id: String,
    pub agent_id: Option<String>,
    pub pr_config: Option<PrConfig>,
    pub project_path: Option<String>,
}
pub type CloudTaskState = Arc<CloudTaskManager>;

pub(crate) fn spawn_task_execution(
    app: tauri::AppHandle,
    manager: CloudTaskState,
    task: CloudTask,
) {
    tokio::spawn(async move {
        let id = task.id.clone();
        let session = task.session_id.clone();
        let _ = app.emit(
            "cloud-agent-event",
            serde_json::json!({"type":"running","task_id":id}),
        );
        let worker = tokio::spawn(run(app.clone(), manager.clone(), task));
        let result = worker
            .await
            .unwrap_or_else(|_| Err("后台任务异常中断".into()));
        if manager.finish(&id, &result).await {
            match result {
                Ok(text) => {
                    let memory = app.state::<ChatState>().memory.clone();
                    memory.write().await.add_message(
                        &session,
                        crate::chat::ChatMessage {
                            role: crate::chat::Role::Assistant,
                            content: format!("[Cloud Agent Result]\n\n{text}"),
                            images: None,
                            tool_calls: None,
                        },
                    );
                    let _ = app.emit(
                        "cloud-agent-event",
                        serde_json::json!({"type":"completed","task_id":id,"result":text}),
                    );
                }
                Err(error) => {
                    let _ = app.emit(
                        "cloud-agent-event",
                        serde_json::json!({"type":"failed","task_id":id,"error":error}),
                    );
                }
            }
        }
    });
}

async fn run(
    app: tauri::AppHandle,
    manager: CloudTaskState,
    task: CloudTask,
) -> Result<String, String> {
    let project = task.project.as_deref().ok_or("任务未绑定项目")?;
    let id = task
        .worktree
        .as_ref()
        .map(|t| t.session_id.clone())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let _guard = app
        .state::<Arc<RunningAgentSessions>>()
        .inner()
        .begin_run(&id)?;
    let check = || {
        if task.cancellation.load(Ordering::SeqCst) {
            Err("任务已取消".to_owned())
        } else {
            Ok(())
        }
    };
    check()?;
    let settings = app.state::<Arc<RwLock<AppSettings>>>().read().await.clone();
    settings.chat_engine(4096)?;
    let (base_url, key) = settings.chat_endpoint();
    let tree = super::worktree::cloud_tree(&app, project, &id, task.worktree.as_ref()).await?;
    manager.bind(&task.id, tree.clone()).await;
    check()?;
    let memory = app.state::<ChatState>().memory.clone();
    let context = memory.read().await.memory_manager().inject_memory_context();
    let def = task.agent_id.as_deref().and_then(|id| {
        app.try_state::<crate::agent::definition::AgentRegistry>()
            .and_then(|r| crate::agent::definition::find_agent(r.inner(), id))
    });
    let rules = super::config::project_instructions(&settings, Some(&tree.path), &[]);
    let mut agent = AgentInstance::new(
        app.clone(),
        id.clone(),
        vec![crate::llm::ChatMessage::text("user", &task.message)],
        settings.llm_provider,
        key,
        base_url,
        settings.chat_model,
        Some(tree.path.clone()),
        rules,
        task.cancellation.clone(),
        def.as_ref(),
        Some(context),
    );
    let text = agent.run().await?;
    check()?;
    if let Some(mut config) = task.pr_config {
        super::worktree::cloud_tree(&app, project, &id, Some(&tree)).await?;
        check()?;
        config.repo_path = tree.path;
        match create_github_pr(&config, &task.cancellation).await {
            Ok(url) => manager.set_pr_url(&task.id, url).await,
            Err(e) => return Ok(format!("{text}\n\n创建 PR 失败：{e}")),
        }
    }
    Ok(text)
}

#[tauri::command]
pub async fn start_cloud_agent(
    app: tauri::AppHandle,
    params: StartCloudAgentParams,
    task_manager: State<'_, CloudTaskState>,
    settings: State<'_, Arc<RwLock<AppSettings>>>,
) -> Result<TaskId, String> {
    if params.message.trim().is_empty() {
        return Err("请输入任务内容".into());
    }
    let settings = settings.read().await;
    let project = params
        .project_path
        .or_else(|| settings.project_paths.first().cloned())
        .ok_or("请先打开 Git 项目")?;
    if let Some(config) = &params.pr_config {
        let canonical = |s: &str| std::fs::canonicalize(s).map_err(|e| e.to_string());
        if canonical(&config.repo_path)? != canonical(&project)? {
            return Err("PR 目标与任务项目不一致".into());
        }
    }
    drop(settings);
    let task = CloudTask {
        id: format!("cloud-{}", uuid::Uuid::new_v4()),
        session_id: params.session_id,
        status: CloudTaskStatus::Pending,
        message: params.message,
        created_at: chrono::Utc::now().timestamp(),
        completed_at: None,
        result: None,
        pr_config: params.pr_config,
        pr_url: None,
        agent_id: params.agent_id,
        project: Some(project),
        worktree: None,
        cancellation: Default::default(),
    };
    let id = task_manager.register(task).await;
    let claimed = task_manager.claim(&id, false).await?;
    spawn_task_execution(app, task_manager.inner().clone(), claimed);
    Ok(id)
}

#[tauri::command]
pub async fn resume_cloud_task(
    app: tauri::AppHandle,
    legacy_project: Option<String>,
    task_id: String,
    task_manager: State<'_, CloudTaskState>,
) -> Result<(), String> {
    let claimed = task_manager
        .claim_in(&task_id, true, legacy_project)
        .await?;
    spawn_task_execution(app, task_manager.inner().clone(), claimed);
    Ok(())
}

#[tauri::command]
pub async fn get_cloud_task(
    task_id: String,
    task_manager: State<'_, CloudTaskState>,
) -> Result<Option<CloudTask>, String> {
    Ok(task_manager.get(&task_id).await)
}
#[tauri::command]
pub async fn list_cloud_tasks(
    task_manager: State<'_, CloudTaskState>,
) -> Result<Vec<serde_json::Value>, String> {
    let mut rows = Vec::new();
    for task in task_manager.list().await {
        let mut row = serde_json::json!(task);
        if let Some(tree) = &task.worktree {
            if task.status == CloudTaskStatus::Running {
                row["approvals"] =
                    serde_json::json!(crate::agent::hooks::pending_for(&tree.session_id));
            }
            row["released"] = serde_json::json!(!std::path::Path::new(&tree.path).is_dir());
        }
        rows.push(row);
    }
    Ok(rows)
}
#[tauri::command]
pub async fn cancel_cloud_task(
    app: tauri::AppHandle,
    task_id: String,
    task_manager: State<'_, CloudTaskState>,
) -> Result<(), String> {
    task_manager.cancel(&task_id).await?;
    let _ = app.emit(
        "cloud-agent-event",
        serde_json::json!({"type":"cancelled","task_id":task_id}),
    );
    Ok(())
}
