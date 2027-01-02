//! Cloud Agent — background asynchronous agent execution.
//!
//! Allows starting agent tasks that run independently of the frontend.
//! Tasks are tracked with status, and results can be retrieved later.
//! Optionally, completed tasks can auto-create GitHub PRs.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::Manager;
use tokio::sync::Mutex;

use std::sync::atomic::{AtomicBool, Ordering};

/// Unique task identifier.
pub type TaskId = String;

/// Status of a cloud agent task.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CloudTaskStatus {
    /// Queued, waiting to start
    Pending,
    /// Currently executing
    Running,
    /// Completed successfully
    Completed,
    /// Failed with an error message
    Failed(String),
    /// Cancelled by user
    Cancelled,
    /// Interrupted by app restart — was Running/Pending when the process died.
    /// Resumable via the `resume_cloud_task` command.
    Interrupted,
}

impl CloudTaskStatus {
    /// Stable lowercase label for the frontend / logs.
    pub fn label(&self) -> &str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed(_) => "failed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }
}

/// Configuration for auto-creating a GitHub PR on completion.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrConfig {
    /// Local path to the git repository
    pub repo_path: String,
    /// Branch name to create/use for the PR
    pub branch_name: String,
    /// Git commit message for agent changes
    pub commit_message: String,
    /// PR title
    pub pr_title: String,
    /// PR body/description
    #[serde(default)]
    pub pr_description: String,
    /// GitHub remote name (default: "origin")
    #[serde(default = "default_remote")]
    pub remote: String,
    /// Base branch to target (default: "main")
    #[serde(default = "default_base_branch")]
    pub base_branch: String,
}

fn default_remote() -> String {
    "origin".to_string()
}
fn default_base_branch() -> String {
    "main".to_string()
}

/// A single cloud agent task.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudTask {
    pub id: TaskId,
    pub session_id: String,
    pub status: CloudTaskStatus,
    /// Original user message
    pub message: String,
    /// Unix timestamp when created
    pub created_at: i64,
    /// Unix timestamp when completed/failed
    pub completed_at: Option<i64>,
    /// Final output text (if completed)
    pub result: Option<String>,
    /// PR configuration (if PR should be created on completion)
    pub pr_config: Option<PrConfig>,
    /// PR URL (if PR was created)
    pub pr_url: Option<String>,
    /// Agent definition id used for execution (resume re-runs with the same agent)
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub worktree: Option<crate::commands::worktree::TaskTree>,
    #[serde(skip)]
    pub cancellation: Arc<AtomicBool>,
}

/// Shared state for cloud task management.
///
/// When constructed with [`CloudTaskManager::with_storage`], every state
/// change is persisted to a JSON file so tasks survive app restarts.
/// Tasks that were Running/Pending at load time are marked `Interrupted`
/// (the process died mid-flight) and can be resumed via `resume_cloud_task`.
pub struct CloudTaskManager {
    tasks: Mutex<HashMap<TaskId, CloudTask>>,
    /// Persistence file path (`None` disables persistence, used in tests)
    storage_path: Option<PathBuf>,
}

impl Default for CloudTaskManager {
    fn default() -> Self {
        Self::new()
    }
}

impl CloudTaskManager {
    pub fn new() -> Self {
        Self {
            tasks: Mutex::new(HashMap::new()),
            storage_path: None,
        }
    }

    /// Construct with disk persistence: loads existing tasks from `path` and
    /// marks tasks that were Running/Pending (interrupted by a restart) as
    /// `Interrupted` so the user can resume them.
    pub fn with_storage(path: PathBuf) -> Self {
        let mut tasks = HashMap::new();
        if let Ok(content) = std::fs::read_to_string(&path)
            && let Ok(list) = serde_json::from_str::<Vec<CloudTask>>(&content)
        {
            for mut task in list {
                if matches!(
                    task.status,
                    CloudTaskStatus::Pending | CloudTaskStatus::Running
                ) {
                    task.status = CloudTaskStatus::Interrupted;
                }
                tasks.insert(task.id.clone(), task);
            }
            log::info!(
                "[CloudTask] Loaded {} tasks from {}",
                tasks.len(),
                path.display()
            );
        }
        Self {
            tasks: Mutex::new(tasks),
            storage_path: Some(path),
        }
    }

    /// Write the current task snapshot back to disk (no-op without storage).
    async fn persist(&self) {
        let Some(path) = self.storage_path.clone() else {
            return;
        };
        let tasks = self.tasks.lock().await;
        let snapshot: Vec<CloudTask> = tasks.values().cloned().collect();
        // Serialize and replace under the same lock so an older snapshot
        // cannot overwrite a newer cancellation or completion.
        let save = || -> std::io::Result<()> {
            use std::io::Write;
            let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
            std::fs::create_dir_all(parent)?;
            let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer(&mut tmp, &snapshot)?;
            tmp.flush()?;
            tmp.as_file().sync_all()?;
            tmp.persist(&path)?;
            Ok(())
        };
        if let Err(e) = save() {
            log::warn!("[CloudTask] Failed to persist tasks: {e}");
        }
    }

    /// Register a new pending task. Returns the task ID.
    pub async fn register(&self, task: CloudTask) -> TaskId {
        let id = task.id.clone();
        let mut tasks = self.tasks.lock().await;
        tasks.insert(id.clone(), task);
        drop(tasks);
        self.persist().await;
        id
    }

    pub async fn claim(&self, id: &str, resume: bool) -> Result<CloudTask, String> {
        self.claim_in(id, resume, None).await
    }

    pub async fn claim_in(
        &self,
        id: &str,
        resume: bool,
        legacy_project: Option<String>,
    ) -> Result<CloudTask, String> {
        let mut tasks = self.tasks.lock().await;
        let task = tasks.get_mut(id).ok_or("任务不存在")?;
        let ready = if resume {
            matches!(
                task.status,
                CloudTaskStatus::Interrupted | CloudTaskStatus::Failed(_)
            )
        } else {
            task.status == CloudTaskStatus::Pending
        };
        if !ready {
            return Err(format!("当前状态无法启动任务 {}", task.status.label()));
        }
        if let Some(root) = legacy_project {
            if !resume || task.project.is_some() || task.worktree.is_some() {
                return Err("已有项目关联，不能重新指定项目".into());
            }
            let path = std::fs::canonicalize(&root).map_err(|_| "选择的项目不可用")?;
            if !path.is_dir() {
                return Err("请选择项目目录".into());
            }
            if let Some(config) = &task.pr_config
                && std::fs::canonicalize(&config.repo_path).ok().as_ref() != Some(&path)
            {
                return Err("项目与原 PR 仓库不一致".into());
            }
            task.project = Some(root);
        }
        if task.project.is_none() {
            return Err("请先确认旧任务所属的项目".into());
        }
        task.cancellation = Default::default();
        task.status = CloudTaskStatus::Running;
        task.completed_at = None;
        task.result = None;
        let claimed = task.clone();
        drop(tasks);
        self.persist().await;
        Ok(claimed)
    }

    pub async fn bind(&self, id: &str, tree: crate::commands::worktree::TaskTree) {
        if let Some(task) = self.tasks.lock().await.get_mut(id) {
            task.worktree = Some(tree);
        }
        self.persist().await;
    }

    pub async fn cancel(&self, id: &str) -> Result<(), String> {
        let mut tasks = self.tasks.lock().await;
        let task = tasks.get_mut(id).ok_or("任务不存在")?;
        if !matches!(
            task.status,
            CloudTaskStatus::Pending | CloudTaskStatus::Running
        ) {
            return Err("任务已结束".into());
        }
        task.cancellation.store(true, Ordering::SeqCst);
        task.status = CloudTaskStatus::Cancelled;
        task.completed_at = Some(chrono::Utc::now().timestamp());
        drop(tasks);
        self.persist().await;
        Ok(())
    }

    pub async fn finish(&self, id: &str, result: &Result<String, String>) -> bool {
        let mut tasks = self.tasks.lock().await;
        let Some(task) = tasks.get_mut(id) else {
            return false;
        };
        if task.status != CloudTaskStatus::Running {
            return false;
        }
        match result {
            Ok(text) => {
                task.status = CloudTaskStatus::Completed;
                task.result = Some(text.clone());
            }
            Err(e) => task.status = CloudTaskStatus::Failed(e.clone()),
        }
        task.completed_at = Some(chrono::Utc::now().timestamp());
        drop(tasks);
        self.persist().await;
        true
    }

    /// Set PR URL on a completed task.
    pub async fn set_pr_url(&self, id: &str, pr_url: String) {
        let mut tasks = self.tasks.lock().await;
        if let Some(task) = tasks.get_mut(id) {
            task.pr_url = Some(pr_url);
        }
        drop(tasks);
        self.persist().await;
    }

    /// Get a single task by ID.
    pub async fn get(&self, id: &str) -> Option<CloudTask> {
        let tasks = self.tasks.lock().await;
        tasks.get(id).cloned()
    }

    /// List all tasks, newest first.
    pub async fn list(&self) -> Vec<CloudTask> {
        let tasks = self.tasks.lock().await;
        let mut list: Vec<_> = tasks.values().cloned().collect();
        list.sort_by_key(|t| -t.created_at);
        list
    }
}

/// Spawn a sub-agent in the background (fire-and-forget with completion
/// notification). Reuses the same execution template as `start_cloud_agent`:
/// register a CloudTask → spawn → run AgentInstance → complete/fail → emit
/// "cloud-agent-event" → persist result to the session.
///
/// Deliberately a *synchronous* function: it only resolves state and calls
/// `tokio::spawn`, so it can be called from the agent main loop (which runs
/// inside another `tokio::spawn` with `Send` requirements) without the
/// `Send` propagation problem an `async fn` would cause.
///
/// Returns the task ID on success (tool result), or an error message.
pub fn spawn_background_sub_agent(
    app: tauri::AppHandle,
    session_id: String,
    task: String,
    agent_id: String,
    project_path: Option<String>,
) -> Result<String, String> {
    // Resolve task manager (registered in lib.rs setup)
    let task_manager = app
        .try_state::<crate::commands::cloud::CloudTaskState>()
        .map(|s| s.inner().clone())
        .ok_or_else(|| "Error: CloudTaskManager not available".to_string())?;

    let project = project_path.ok_or("后台任务需要 Git 项目")?;
    let id = format!("bg-{}", uuid::Uuid::new_v4());
    let record = CloudTask {
        id: id.clone(),
        session_id,
        status: CloudTaskStatus::Pending,
        message: task,
        created_at: chrono::Utc::now().timestamp(),
        completed_at: None,
        result: None,
        pr_config: None,
        pr_url: None,
        agent_id: Some(agent_id),
        project: Some(project),
        worktree: None,
        cancellation: Default::default(),
    };
    tokio::spawn(async move {
        let task_id = task_manager.register(record).await;
        if let Ok(task) = task_manager.claim(&task_id, false).await {
            crate::commands::cloud::spawn_task_execution(app, task_manager, task);
        }
    });
    Ok(id)
}

/// Attempt to create a GitHub PR from agent changes.
///
/// Steps:
/// 1. cd to repo_path
/// 2. Validate the remote branch name
/// 3. git add -A && git commit -m "message"
/// 4. git push to remote/branch
/// 5. Use `gh pr create` to create the PR
///
/// Returns the PR URL on success.
pub async fn create_github_pr(config: &PrConfig, cancelled: &AtomicBool) -> Result<String, String> {
    let check = || {
        if cancelled.load(Ordering::Acquire) {
            Err("任务已取消".to_owned())
        } else {
            Ok(())
        }
    };
    use tokio::process::Command;

    let repo = &config.repo_path;
    let branch = &config.branch_name;
    let remote = &config.remote;
    let base = &config.base_branch;

    // Keep HEAD on the managed worktree branch; publish it under the
    // explicitly requested remote name without switching local branches.
    if [branch, remote, base].iter().any(|s| {
        s.is_empty()
            || s.starts_with('-')
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
    }) {
        return Err("无效的分支或远端名称".into());
    }
    for args in [
        vec!["add", "-A"],
        vec!["commit", "-m", &config.commit_message],
    ] {
        check()?;
        let status = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if !status.status.success() {
            return Err(String::from_utf8_lossy(&status.stderr).into_owned());
        }
    }

    // 3. Push
    check()?;
    let output = Command::new("git")
        .args([
            "-C",
            repo,
            "push",
            remote,
            &format!("HEAD:refs/heads/{branch}"),
        ])
        .output()
        .await
        .map_err(|e| format!("git push failed: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git push failed: {}", stderr));
    }

    // 4. Create PR via GitHub CLI
    let pr_title = &config.pr_title;
    let pr_body = if config.pr_description.is_empty() {
        "🤖 Auto-generated by NeoCoder Cloud Agent".to_string()
    } else {
        config.pr_description.clone()
    };

    check()?;
    let output = Command::new("gh")
        .current_dir(repo)
        .args([
            "pr", "create", "--head", branch, "--base", base, "--title", pr_title, "--body",
            &pr_body,
        ])
        .output()
        .await
        .map_err(|e| format!("gh pr create failed: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("gh pr create failed: {}", stderr));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let pr_url = stdout.trim().to_string();

    Ok(pr_url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_task(id: &str, status: CloudTaskStatus) -> CloudTask {
        CloudTask {
            id: id.to_string(),
            session_id: "s1".to_string(),
            status,
            message: format!("task {}", id),
            created_at: 1,
            completed_at: None,
            result: None,
            pr_config: None,
            pr_url: None,
            agent_id: None,
            project: Some("repo".into()),
            worktree: None,
            cancellation: Default::default(),
        }
    }

    #[tokio::test]
    async fn test_persist_and_reload_marks_interrupted() {
        let dir = std::env::temp_dir().join(format!("cloud-task-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cloud_tasks.json");

        let manager = CloudTaskManager::with_storage(path.clone());
        manager
            .register(sample_task("t1", CloudTaskStatus::Running))
            .await;
        manager
            .register(sample_task("t2", CloudTaskStatus::Completed))
            .await;

        // 状态变更后快照已写盘
        assert!(path.exists());

        // 模拟重启：从磁盘重新加载
        let reloaded = CloudTaskManager::with_storage(path.clone());
        assert_eq!(reloaded.list().await.len(), 2);
        // 运行中的任务被标记为 Interrupted，等待用户恢复
        assert_eq!(
            reloaded.get("t1").await.unwrap().status,
            CloudTaskStatus::Interrupted
        );
        // 已完成的任务原样保留
        assert_eq!(
            reloaded.get("t2").await.unwrap().status,
            CloudTaskStatus::Completed
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn test_status_updates_persist() {
        let dir = std::env::temp_dir().join(format!("cloud-task-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cloud_tasks.json");

        let manager = CloudTaskManager::with_storage(path.clone());
        manager
            .register(sample_task("t1", CloudTaskStatus::Pending))
            .await;
        manager.claim("t1", false).await.unwrap();
        assert!(manager.finish("t1", &Ok("done".into())).await);

        let reloaded = CloudTaskManager::with_storage(path.clone());
        let task = reloaded.get("t1").await.unwrap();
        assert_eq!(task.status, CloudTaskStatus::Completed);
        assert_eq!(task.result.as_deref(), Some("done"));
        assert!(task.completed_at.is_some());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn test_without_storage_skips_persistence() {
        let manager = CloudTaskManager::new();
        manager
            .register(sample_task("t1", CloudTaskStatus::Pending))
            .await;
        manager.claim("t1", false).await.unwrap();
        assert_eq!(manager.list().await.len(), 1);
    }

    #[tokio::test]
    async fn cancellation_wins_and_only_one_resume_can_start() {
        let manager = CloudTaskManager::new();
        manager
            .register(sample_task("job", CloudTaskStatus::Interrupted))
            .await;
        let (a, b) = tokio::join!(manager.claim("job", true), manager.claim("job", true));
        assert_ne!(a.is_ok(), b.is_ok());
        let worker = a.or(b).unwrap();
        manager.cancel("job").await.unwrap();
        assert!(worker.cancellation.load(Ordering::Acquire));
        assert!(!manager.finish("job", &Ok("late".into())).await);
        assert!(!manager.finish("job", &Err("late".into())).await);
        let saved = manager.get("job").await.unwrap();
        assert!(saved.result.is_none());
        assert_eq!(saved.status, CloudTaskStatus::Cancelled);
        assert!(manager.claim("job", true).await.is_err());
    }

    #[tokio::test]
    async fn old_task_requires_explicit_project_binding_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let manager = CloudTaskManager::new();
        let mut old = sample_task("old", CloudTaskStatus::Interrupted);
        old.project = None;
        manager.register(old).await;
        assert!(manager.claim("old", true).await.is_err());
        let task = manager
            .claim_in("old", true, Some(root.clone()))
            .await
            .unwrap();
        assert_eq!(task.project.as_ref(), Some(&root));
        assert!(manager.finish("old", &Err("test".into())).await);
        assert!(
            manager
                .claim_in("old", true, Some("different".into()))
                .await
                .is_err()
        );
        assert_eq!(
            manager.claim("old", true).await.unwrap().project,
            Some(root)
        );
    }

    #[test]
    fn test_status_label() {
        assert_eq!(CloudTaskStatus::Pending.label(), "pending");
        assert_eq!(CloudTaskStatus::Running.label(), "running");
        assert_eq!(CloudTaskStatus::Completed.label(), "completed");
        assert_eq!(CloudTaskStatus::Failed("x".into()).label(), "failed");
        assert_eq!(CloudTaskStatus::Cancelled.label(), "cancelled");
        assert_eq!(CloudTaskStatus::Interrupted.label(), "interrupted");
    }
}
