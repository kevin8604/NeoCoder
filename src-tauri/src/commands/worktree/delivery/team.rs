//! Share only an explicitly selected folder's NeoCoder data file.
use super::*;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    sync::{LazyLock, Mutex as SyncMutex},
};
use tauri_plugin_dialog::DialogExt;

static FOLDERS: LazyLock<SyncMutex<HashMap<String, PathBuf>>> = LazyLock::new(Default::default);
const FILE: &str = "neocoder-team.json";
const MAX: usize = 512 * 1024;
fn load(root: &Path) -> Result<Option<String>, String> {
    let file = root.join(FILE);
    match fs::symlink_metadata(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Ok(m) if m.is_file() && m.len() <= MAX as u64 => fs::read_to_string(file)
            .map(Some)
            .map_err(|_| "无法读取共享包，请检查 UTF-8 编码".into()),
        _ => Err("共享包不可读、为链接或超过 512 KB".into()),
    }
}
fn publish(root: &Path, expected: Option<String>, content: &str) -> Result<(), String> {
    if content.len() > MAX {
        return Err("包超过 512 KB".into());
    }
    let data: Value = serde_json::from_str(content).map_err(|_| "不是有效的 JSON")?;
    if data["schema"] != "neocoder.team.v1" || !data["entries"].is_array() {
        return Err("团队包格式错误".into());
    }
    let lock = root.join(".neocoder-team.lock");
    let guard = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)
        .map_err(|_| "共享目录只读或正在同步，请稍后刷新")?;
    let result = (|| {
        if load(root)? != expected {
            return Err("共享版本已变化，请重新预览".into());
        }
        let temp = root.join(format!(".neocoder-{}", Uuid::new_v4()));
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| e.to_string())?;
        let write = f.write_all(content.as_bytes()).and_then(|_| f.sync_all());
        drop(f);
        if let Err(e) = write.and_then(|_| fs::rename(&temp, root.join(FILE))) {
            let _ = fs::remove_file(temp);
            return Err(e.to_string());
        }
        Ok(())
    })();
    drop(guard);
    let _ = fs::remove_file(lock);
    result
}
#[tauri::command]
pub async fn team_folder(app: tauri::AppHandle) -> Result<Value, String> {
    let Some(folder) = app.dialog().file().blocking_pick_folder() else {
        return Ok(Value::Null);
    };
    let path = folder
        .into_path()
        .map_err(|_| "请选择本地或挂载的共享目录")?
        .canonicalize()
        .map_err(|_| "目录不可读")?;
    let id = Uuid::new_v4().to_string();
    FOLDERS
        .lock()
        .map_err(|_| "目录状态异常")?
        .insert(id.clone(), path.clone());
    Ok(json!({"id":id,"path":path}))
}
#[tauri::command]
pub async fn team_package(
    id: String,
    expected: Option<String>,
    content: Option<String>,
) -> Result<Option<String>, String> {
    let root = FOLDERS
        .lock()
        .map_err(|_| "目录状态异常")?
        .get(&id)
        .cloned()
        .ok_or("请重新选择共享目录")?;
    tokio::task::spawn_blocking(move || {
        if root.canonicalize().ok().as_ref() != Some(&root) {
            return Err("共享目录已改变".into());
        }
        if let Some(text) = content {
            publish(&root, expected, &text)?;
            Ok(Some(text))
        } else {
            load(&root)
        }
    })
    .await
    .map_err(|_| "同步中断")?
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_other_writers() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let data = r#"{"schema":"neocoder.team.v1","entries":[]}"#;
        publish(&root, None, data).unwrap();
        assert!(publish(&root, None, data).is_err());
        assert!(publish(&root, Some(data.into()), "bad").is_err());
        assert_eq!(load(&root).unwrap().unwrap(), data);
        publish(&root, Some(data.into()), data).unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
