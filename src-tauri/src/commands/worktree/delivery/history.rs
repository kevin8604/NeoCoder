use super::*;
use serde_json::{json, Value};
use std::{fs, io::Write};

#[tauri::command]
pub async fn task_history(
    app: tauri::AppHandle,
    session_id: String,
    project: String,
    offset: u32,
    commit: Option<String>,
) -> Result<String, String> {
    let r = repo(&app, &session_id, &project).await?;
    let data = if let Some(sha) = commit {
        if !matches!(sha.len(), 40 | 64) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("无效提交".into());
        }
        git(
            &r.root,
            &[
                "show",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--stat",
                "--format=fuller",
                &sha,
                "--",
            ],
        )
        .await?
    } else {
        git(
            &r.root,
            &[
                "log",
                "--branches",
                "--remotes",
                "--tags",
                "HEAD",
                "--graph",
                "--decorate=short",
                "--no-color",
                "--date=short",
                "--format=%H %ad %an %d %s",
                "-50",
                &format!("--skip={offset}"),
                "--",
            ],
        )
        .await?
    };
    Ok(data.chars().take(150000).collect())
}

#[derive(Deserialize)]
pub struct Conflict {
    heads: Heads,
    path: String,
    original: Option<String>,
    result: Option<String>,
}
async fn resolve(r: &Repo, c: Conflict) -> Result<Value, String> {
    let s = summary(r).await?;
    if !r.isolated
        || s.heads != c.heads
        || s.heads.merging.as_ref() != Some(&s.heads.target)
        || !s
            .changes
            .iter()
            .any(|f| f.path == c.path && f.conflict && matches!(f.status.as_str(), "UU" | "AA"))
        || operation(&git_dir(&r.root).await?)
    {
        return Err("仅支持当前任务合并中的双侧文本冲突，请刷新".into());
    }
    let file = r.root.join(&c.path);
    let meta = fs::symlink_metadata(&file).map_err(|_| "文件不可读")?;
    if !meta.is_file()
        || meta.len() > 1024 * 1024
        || !file
            .canonicalize()
            .map_err(|_| "路径无效")?
            .starts_with(r.root.canonicalize().map_err(|_| "目录无效")?)
    {
        return Err("仅支持目录内 1 MB 以下的普通文本文件".into());
    }
    let original = fs::read_to_string(&file).map_err(|_| "请用外部编辑器解决非 UTF-8 文件")?;
    if original.contains('\0') {
        return Err("不支持二进制冲突".into());
    }
    if let Some(result) = c.result {
        if c.original.as_ref() != Some(&original) {
            return Err("内容已变化，请重新打开冲突编辑器".into());
        }
        if result.len() > 1024 * 1024
            || result.contains('\0')
            || result.lines().any(|l| {
                ["<<<<<<<", "=======", ">>>>>>>", "|||||||"]
                    .iter()
                    .any(|m| l.starts_with(m))
            })
        {
            return Err("请清除冲突标记并确认文件大小".into());
        }
        let temp = file.with_file_name(format!(".neocoder-{}", Uuid::new_v4()));
        let mut out = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)
            .map_err(|e| e.to_string())?;
        let write = out
            .write_all(result.as_bytes())
            .and_then(|_| out.set_permissions(meta.permissions()));
        drop(out);
        if let Err(e) = write.and_then(|_| fs::rename(&temp, &file)) {
            let _ = fs::remove_file(temp);
            return Err(e.to_string());
        }
        apply(
            r,
            Request {
                heads: c.heads,
                action: "resolved".into(),
                value: c.path,
                staged: None,
            },
        )
        .await
        .map_err(|e| format!("已写入但未暂存，请检查文件：{e}"))?;
        return Ok(Value::Null);
    }
    let mut sides = Vec::new();
    for i in [2, 3] {
        let spec = format!(":{i}:{}", c.path);
        let size = git(&r.root, &["cat-file", "-s", &spec]).await?;
        if size.parse::<usize>().unwrap_or(usize::MAX) > 1024 * 1024 {
            return Err("冲突版本过大".into());
        }
        let mut cmd = Command::new("git");
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        let output = cmd
            .current_dir(&r.root)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .args(["cat-file", "blob", &spec])
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if !output.status.success() || output.stdout.contains(&0) {
            return Err("无法读取文本冲突版本".into());
        }
        sides.push(String::from_utf8(output.stdout).map_err(|_| "版本不是 UTF-8 文本")?);
    }
    Ok(json!({"ours":sides[0],"theirs":sides[1],"original":original}))
}
#[tauri::command]
pub async fn task_conflict(
    app: tauri::AppHandle,
    activity: State<'_, Arc<RunningAgentSessions>>,
    session_id: String,
    project: String,
    request: Conflict,
) -> Result<Value, String> {
    let _lock = DELIVERY.lock().await;
    let _guard = activity.inner().begin_run(&session_id)?;
    resolve(&repo(&app, &session_id, &project).await?, request).await
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn edit_conflict_reject_stale_and_stage() {
        let (r, base) = super::super::tests::setup().await;
        for (path, text) in [(&r.root, "task\n"), (&r.project, "project\n")] {
            fs::write(path.join("a.txt"), text).unwrap();
            git(path, &["commit", "-am", "edit"]).await.unwrap();
        }
        let heads = summary(&r).await.unwrap().heads;
        apply(
            &r,
            Request {
                heads,
                action: "merge".into(),
                value: String::new(),
                staged: None,
            },
        )
        .await
        .unwrap();
        let heads = summary(&r).await.unwrap().heads;
        let req = |original, result| Conflict {
            heads: heads.clone(),
            path: "a.txt".into(),
            original,
            result,
        };
        let data = resolve(&r, req(None, None)).await.unwrap();
        assert_eq!(data["ours"], "task\n");
        assert_eq!(data["theirs"], "project\n");
        assert!(resolve(&r, req(Some("old".into()), Some("bad".into())))
            .await
            .is_err());
        resolve(
            &r,
            req(
                Some(data["original"].as_str().unwrap().into()),
                Some("both\n".into()),
            ),
        )
        .await
        .unwrap();
        assert!(!summary(&r).await.unwrap().changes[0].conflict);
        assert_eq!(
            fs::read_to_string(r.project.join("a.txt")).unwrap(),
            "project\n"
        );
        fs::remove_dir_all(base).unwrap();
    }
}
