use crate::commands::config::ConfigState;
use crate::commands::skill::SkillState;
use crate::config::Workspace;
use crate::fs_service::FileService;
use crate::fs_watcher::FileWatcher;
use crate::rag::CodeIndexer;
use std::collections::HashMap;
use std::sync::Arc;
use tauri::{Manager, State};

/// Distinct from FileSnapshotStore: review records include the post-edit version.
#[derive(Default)]
pub struct FileSnapshots(std::sync::Mutex<HashMap<String, HashMap<String, ReviewFile>>>);

#[derive(Clone)]
pub struct ReviewFile {
    pub original: String,
    pub edited: Option<String>,
}

#[derive(serde::Serialize)]
pub struct FileTreeItem {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub children: Option<Vec<FileTreeItem>>,
}

/// Default ignore patterns for file tree listing
const IGNORE_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".cache",
    "__pycache__",
    ".venv",
    "env",
    ".idea",
    ".vscode",
    ".vs",
    ".DS_Store",
];

fn should_ignore(name: &str) -> bool {
    name.starts_with('.') || IGNORE_DIRS.contains(&name)
}

fn list_directory(path: &std::path::Path, max_depth: u32, current_depth: u32) -> Vec<FileTreeItem> {
    let mut items = Vec::new();

    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(_) => return items,
    };

    let mut entries: Vec<_> = entries
        .filter_map(|e| e.ok())
        .filter(|e| !should_ignore(&e.file_name().to_string_lossy()))
        .collect();

    entries.sort_by_key(|e| {
        (
            !e.file_type().map(|t| t.is_dir()).unwrap_or(false),
            e.file_name(),
        )
    });

    for entry in entries {
        let entry_path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);

        let children = if is_dir && current_depth < max_depth {
            let sub = list_directory(&entry_path, max_depth, current_depth + 1);
            Some(sub)
        } else if is_dir {
            Some(vec![]) // Show as expandable but don't load children
        } else {
            None
        };

        items.push(FileTreeItem {
            name,
            path: entry_path.to_string_lossy().to_string(),
            is_dir,
            children,
        });
    }

    items
}

/// Open (create-or-activate) a workspace directory.
///
/// If the canonical path is not yet registered as a workspace it is created;
/// either way the workspace becomes active: watcher + code index + project
/// skills are switched atomically (see `commands::workspace::activate_ws`).
#[tauri::command]
pub async fn open_project(
    path: String,
    app: tauri::AppHandle,
    state: State<'_, ConfigState>,
    watcher: State<'_, Arc<std::sync::Mutex<FileWatcher>>>,
    indexer: State<'_, Arc<CodeIndexer>>,
    skill_state: State<'_, SkillState>,
) -> Result<Workspace, String> {
    let p = std::path::Path::new(&path);
    if !p.exists() {
        return Err(format!("Path does not exist: {}", path));
    }
    if !p.is_dir() {
        return Err(format!("Path is not a directory: {}", path));
    }

    let canonical = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let canonical_str = canonical.to_string_lossy().to_string();
    let canonical_lower = canonical_str.to_lowercase();

    let mut settings = state.manager.write().await.get_settings().await;

    // Create the workspace entry if this path is new
    let workspace_id = {
        let existing = settings
            .workspaces
            .iter()
            .find(|w| w.path.to_lowercase() == canonical_lower)
            .map(|w| w.id.clone());
        match existing {
            Some(id) => id,
            None => {
                let ws = Workspace::new(canonical_str.clone());
                let id = ws.id.clone();
                settings.workspaces.push(ws);
                log::info!("[Workspace] Registered new workspace: {}", canonical_str);
                id
            }
        }
    };

    // Keep legacy project_paths list in sync (MRU, max 10) for older consumers
    settings
        .project_paths
        .retain(|pp| pp.to_lowercase() != canonical_lower);
    settings.project_paths.insert(0, canonical_str.clone());
    settings.project_paths.truncate(10);

    let config_dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    let result = crate::commands::workspace::activate_ws(
        &mut settings,
        &workspace_id,
        watcher.inner(),
        indexer.inner(),
        skill_state.inner(),
        &config_dir,
    )
    .await?;

    state
        .manager
        .write()
        .await
        .update_settings(settings)
        .await?;
    Ok(result)
}

#[tauri::command]
pub async fn get_file_tree(
    path: String,
    max_depth: Option<u32>,
) -> Result<Vec<FileTreeItem>, String> {
    let root = std::path::Path::new(&path);
    if !root.is_dir() {
        return Err("Path is not a directory".to_string());
    }

    let depth = max_depth.unwrap_or(2); // Default: 2 levels deep
    Ok(list_directory(root, depth, 0))
}

#[tauri::command]
pub async fn read_file(path: String) -> Result<String, String> {
    FileService::read_text(std::path::Path::new(&path), None, None)
}

#[tauri::command]
pub async fn write_file(path: String, content: String) -> Result<(), String> {
    FileService::write_text(std::path::Path::new(&path), &content, None, None, false)
}

#[tauri::command]
pub async fn create_file(path: String, content: Option<String>) -> Result<(), String> {
    FileService::write_text(
        std::path::Path::new(&path),
        content.as_deref().unwrap_or(""),
        None,
        None,
        false,
    )
}

#[tauri::command]
pub async fn create_directory(path: String) -> Result<(), String> {
    FileService::create_dir_all(std::path::Path::new(&path), None, None)
}

#[tauri::command]
pub async fn delete_file(path: String) -> Result<(), String> {
    FileService::remove(std::path::Path::new(&path), None, None)
}

#[tauri::command]
pub async fn rename_file(source: String, destination: String) -> Result<(), String> {
    FileService::rename(
        std::path::Path::new(&source),
        std::path::Path::new(&destination),
        None,
        None,
    )
}

pub fn save_snapshots(session: &str, files: HashMap<String, ReviewFile>, global: &FileSnapshots) {
    let mut store = global.0.lock().unwrap_or_else(|e| e.into_inner());
    store.insert(session.to_string(), files);
}

fn decide(
    store: &FileSnapshots,
    session: &str,
    path: Option<String>,
    keep: bool,
) -> Result<usize, String> {
    let mut sessions = store.0.lock().map_err(|e| e.to_string())?;
    let files = sessions.get_mut(session).ok_or("没有此会话的文件快照")?;
    let paths: Vec<_> = match path {
        Some(p) if files.contains_key(&p) => vec![p],
        Some(_) => return Err("文件不属于此任务或已经处理".into()),
        None => files.keys().cloned().collect(),
    };
    if !keep {
        for p in &paths {
            let current = match std::fs::read_to_string(p) {
                Ok(text) => Some(text),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.to_string()),
            };
            if current != files[p].edited {
                return Err(format!("文件已有其他修改，不能撤销：{p}"));
            }
        }
    }
    for p in &paths {
        if !keep {
            std::fs::write(p, &files[p].original).map_err(|e| e.to_string())?;
        }
        files.remove(p);
    }
    if files.is_empty() {
        sessions.remove(session);
    }
    Ok(paths.len())
}

#[tauri::command]
pub fn accept_change(
    snapshots: State<'_, FileSnapshots>,
    session_id: String,
    file_path: String,
) -> Result<(), String> {
    decide(&snapshots, &session_id, Some(file_path), true).map(|_| ())
}
#[tauri::command]
pub fn reject_change(
    snapshots: State<'_, FileSnapshots>,
    session_id: String,
    file_path: String,
) -> Result<(), String> {
    decide(&snapshots, &session_id, Some(file_path), false).map(|_| ())
}
#[tauri::command]
pub fn accept_all_changes(
    snapshots: State<'_, FileSnapshots>,
    session_id: String,
) -> Result<usize, String> {
    decide(&snapshots, &session_id, None, true)
}
#[tauri::command]
pub fn reject_all_changes(
    snapshots: State<'_, FileSnapshots>,
    session_id: String,
) -> Result<usize, String> {
    decide(&snapshots, &session_id, None, false)
}

#[cfg(test)]
mod review_tests {
    use super::*;
    #[test]
    fn sessions_cannot_restore_each_others_files() {
        let store = FileSnapshots::default();
        let file = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let path = file.to_string_lossy().to_string();
        let snapshot = |before: &str, after: &str| {
            HashMap::from([(
                path.clone(),
                ReviewFile {
                    original: before.into(),
                    edited: Some(after.into()),
                },
            )])
        };
        save_snapshots("a", snapshot("base", "first"), &store);
        save_snapshots("b", snapshot("first", "second"), &store);
        std::fs::write(&file, "second").unwrap();
        assert!(decide(&store, "a", None, false).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "second");
        assert_eq!(decide(&store, "b", None, false).unwrap(), 1);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "first");
        assert_eq!(decide(&store, "a", Some(path), true).unwrap(), 1);
        assert!(decide(&store, "a", None, false).is_err());
        std::fs::remove_file(file).unwrap();
    }
}
