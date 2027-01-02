//! A managed checkout belongs to one conversation. Keep its binding outside
//! the repository so a checkout cannot overwrite another task's metadata.
pub mod delivery;
use super::chat::RunningAgentSessions;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::{Manager, State};
use tokio::process::Command;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskTree {
    pub session_id: String,
    pub project: String,
    pub path: String,
    pub branch: String,
}

fn directory(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join("task-worktrees"))
}

fn record(dir: &Path, id: &str) -> Result<PathBuf, String> {
    let id = Uuid::parse_str(id).map_err(|_| "无效的任务 ID")?;
    Ok(dir.join(format!("{id}.json")))
}

fn read(path: &Path) -> Result<TaskTree, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    serde_json::from_slice(&data).map_err(|e| e.to_string())
}

async fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let result = cmd
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["-c", "core.longpaths=true"])
        .args(args)
        .output()
        .await
        .map_err(|e| format!("Git: {e}"))?;
    if !result.status.success() {
        return Err(format!("{}\n{}", String::from_utf8_lossy(&result.stderr), String::from_utf8_lossy(&result.stdout)).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&result.stdout)
        .trim_end()
        .to_string())
}

async fn create(dir: &Path, project: &str, id: &str) -> Result<TaskTree, String> {
    create_at(dir, project, id, None).await
}

async fn create_at(dir: &Path, project: &str, id: &str, commit: Option<&str>) -> Result<TaskTree, String> {
    let file = record(dir, id)?;
    if file.try_exists().map_err(|e| e.to_string())? {
        return Err("此任务已有工作树".into());
    }
    let source = Path::new(project);
    let root = PathBuf::from(git(source, &["rev-parse", "--show-toplevel"]).await?);
    let revision = commit.unwrap_or("HEAD");
    let prefix = git(source, &["rev-parse", "--show-prefix"]).await?;
    if !prefix.is_empty() {
        git(source, &["rev-parse", "--verify", &format!("{revision}:./")])
            .await
            .map_err(|_| "项目子目录尚未提交，无法在 HEAD 创建工作树".to_string())?;
    }
    let base = git(source, &["rev-parse", "--verify", &format!("{revision}^{{commit}}")])
        .await
        .map_err(|_| "请先在 Git 仓库中完成首次提交".to_string())?;
    let dest = root.parent().ok_or("仓库没有可用的父目录")?.join(format!(
        "neocoder-{}",
        Uuid::parse_str(id).unwrap().simple()
    ));
    let branch = format!("neocoder/{id}");
    let path = if prefix.is_empty() {
        dest.clone()
    } else {
        dest.join(prefix.trim_end_matches('/'))
    };
    let tree = TaskTree {
        session_id: id.into(),
        project: project.into(),
        path: path.to_string_lossy().into_owned(),
        branch,
    };
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec(&tree).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let result = git(
        &root,
        &[
            "worktree",
            "add",
            "-b",
            &tree.branch,
            "--",
            dest.to_str().ok_or("工作树路径无法编码")?,
            &base,
        ],
    )
    .await;
    if let Err(err) = result {
        let _ = std::fs::remove_file(tmp);
        return Err(err);
    }
    std::fs::rename(tmp, file).map_err(|e| format!("已创建 {}，保存关联失败：{e}", tree.path))?;
    verify(&tree).await?;
    Ok(tree)
}

async fn verify(tree: &TaskTree) -> Result<PathBuf, String> {
    let path = Path::new(&tree.path);
    let root = PathBuf::from(git(path, &["rev-parse", "--show-toplevel"]).await?);
    let expected = format!(
        "neocoder-{}",
        Uuid::parse_str(&tree.session_id)
            .map_err(|e| e.to_string())?
            .simple()
    );
    if root.file_name().and_then(|s| s.to_str()) != Some(&expected) || !root.join(".git").is_file()
    {
        return Err("工作树目录失效，已停止操作".into());
    }
    let branch = git(path, &["symbolic-ref", "--short", "HEAD"]).await?;
    if branch != tree.branch {
        return Err(format!("工作树分支已更改，请切回 {}", tree.branch));
    }
    Ok(root)
}

pub(crate) async fn cloud_tree(
    app: &tauri::AppHandle,
    project: &str,
    id: &str,
    expected: Option<&TaskTree>,
) -> Result<TaskTree, String> {
    let dir = directory(app)?;
    if let Some(expected) = expected {
        let tree = read(&record(&dir, id)?)?;
        if tree.project != project
            || tree.path != expected.path
            || tree.session_id != id
            || tree.branch != expected.branch
        {
            return Err("后台任务工作树关联已更改".into());
        }
        verify(&tree).await?;
        Ok(tree)
    } else {
        create(&dir, project, id).await
    }
}

pub async fn bound_path(
    app: &tauri::AppHandle,
    id: &str,
    requested: Option<String>,
) -> Result<Option<String>, String> {
    if Uuid::parse_str(id).is_err() {
        return Ok(requested);
    }
    let file = record(&directory(app)?, id)?;
    if !file.try_exists().map_err(|e| e.to_string())? {
        return Ok(requested);
    }
    let tree = read(&file)?;
    verify(&tree).await?;
    Ok(Some(tree.path))
}

#[tauri::command]
pub async fn create_task_worktree(
    app: tauri::AppHandle,
    activity: State<'_, Arc<RunningAgentSessions>>,
    project_path: String,
    session_id: String,
) -> Result<TaskTree, String> {
    let _guard = activity.inner().begin_run(&session_id)?;
    create(&directory(&app)?, &project_path, &session_id).await
}

#[tauri::command]
pub fn list_task_worktrees(app: tauri::AppHandle) -> Result<Vec<TaskTree>, String> {
    let dir = directory(&app)?;
    if !dir.try_exists().map_err(|e| e.to_string())? {
        return Ok(vec![]);
    }
    std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
        .map(|p| read(&p))
        .collect()
}

async fn release(dir: &Path, id: &str) -> Result<(), String> {
    let file = record(dir, id)?;
    let tree = read(&file)?;
    let root = verify(&tree).await?;
    // Never force removal, including ignored build outputs or local configuration.
    if !git(
        &root,
        &[
            "status",
            "--porcelain",
            "--ignored",
            "--untracked-files=all",
        ],
    )
    .await?
    .is_empty()
    {
        return Err("工作树有修改、未跟踪或忽略文件，请先处理后再移除。".into());
    }
    git(
        Path::new(&tree.project),
        &["worktree", "remove", "--", root.to_str().ok_or("路径无效")?],
    )
    .await?;
    std::fs::remove_file(file).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn release_task_worktree(
    app: tauri::AppHandle,
    activity: State<'_, Arc<RunningAgentSessions>>,
    session_id: String,
) -> Result<(), String> {
    let _guard = activity.inner().begin_run(&session_id)?;
    let dir = directory(&app)?;
    let tree = read(&record(&dir, &session_id)?)?;
    let root = verify(&tree).await?;
    if !git(
        &root,
        &[
            "status",
            "--porcelain",
            "--ignored",
            "--untracked-files=all",
        ],
    )
    .await?
    .is_empty()
    {
        return Err("工作树有修改、未跟踪或忽略文件，请先处理后再移除。".into());
    }
    app.state::<super::pty::PtyState>().stop(&session_id);
    crate::agent::tools::run_terminal_session::close_project(&tree.path);
    release(&dir, &session_id).await?;
    super::search::forget_tree(&app, &tree.path);
    Ok(())
}

pub fn is_managed(path: Option<&str>) -> bool {
    path.is_some_and(|p| {
        Path::new(p).ancestors().any(|a| {
            a.file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("neocoder-"))
                .is_some_and(|id| Uuid::parse_str(id).is_ok())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn independent_trees_preserve_index_and_refuse_dirty_removal() {
        let base = std::env::temp_dir().join(format!("neo-wt-{}", Uuid::new_v4()));
        let dir = base.join("metadata");
        let repo = base.join("project with spaces");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]).await.unwrap();
        let file = repo.join("a.txt");
        std::fs::write(&file, "committed").unwrap();
        git(&repo, &["add", "a.txt"]).await.unwrap();
        git(
            &repo,
            &[
                "-c",
                "user.name=Tester",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-m",
                "base",
            ],
        )
        .await
        .unwrap();
        std::fs::write(&file, "staged").unwrap();
        git(&repo, &["add", "a.txt"]).await.unwrap();
        let (a, b) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
        let project = repo.to_str().unwrap();
        let (x, y) = tokio::join!(create(&dir, project, &a), create(&dir, project, &b));
        let (x, y) = (x.unwrap(), y.unwrap());
        assert_ne!(x.branch, y.branch);
        assert_eq!(read(&record(&dir, &a).unwrap()).unwrap().path, x.path);
        assert!(is_managed(Some(&x.path)));
        assert!(create(&dir, project, &a).await.is_err());
        let left = Path::new(&x.path).join("a.txt");
        std::fs::write(&left, "left only").unwrap();
        assert_eq!(
            std::fs::read_to_string(Path::new(&y.path).join("a.txt")).unwrap(),
            "committed"
        );
        assert_eq!(git(&repo, &["show", ":a.txt"]).await.unwrap(), "staged");
        assert!(release(&dir, &a).await.is_err());
        release(&dir, &b).await.unwrap();
        assert_eq!(std::fs::read_to_string(&left).unwrap(), "left only");
        assert!(
            git(&repo, &["rev-parse", "--verify", &y.branch])
                .await
                .is_ok()
        );
        std::fs::write(&left, "committed").unwrap();
        release(&dir, &a).await.unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }
}
