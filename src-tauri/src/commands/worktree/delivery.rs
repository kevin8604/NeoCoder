//! Integrate in the task checkout first. The project can only fast-forward.
pub mod remote;
pub mod audit;
pub mod history;
pub mod team;
use super::*;
use tokio::sync::Mutex;
static DELIVERY: Mutex<()> = Mutex::const_new(());

#[derive(Serialize, Clone, Debug)]
pub struct Change {
    path: String,
    status: String,
    conflict: bool,
    added: Option<usize>,
    removed: Option<usize>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct Heads {
    source: String,
    target: String,
    branch: String,
    merging: Option<String>,
}

#[derive(Serialize, Debug)]
pub struct Summary {
    heads: Heads,
    name: String,
    root: PathBuf,
    changes: Vec<Change>,
    files: Vec<Change>,
    commits: String,
    ahead: usize,
    behind: usize,
    blocked: Option<String>,
    staged: Option<String>,
}

struct Repo {
    root: PathBuf,
    project: PathBuf,
    isolated: bool,
}

async fn top(path: &Path) -> Result<PathBuf, String> {
    Ok(git(path, &["rev-parse", "--show-toplevel"]).await?.into())
}

async fn repo(app: &tauri::AppHandle, id: &str, project: &str) -> Result<Repo, String> {
    let file = record(&directory(app)?, id)?;
    if file.try_exists().map_err(|e| e.to_string())? {
        let tree = read(&file)?;
        if tree.session_id != id
            || tree.project != project
            || tree.branch != format!("neocoder/{id}")
        {
            return Err("任务与项目不匹配".into());
        }
        return Ok(Repo {
            root: verify(&tree).await?,
            project: top(Path::new(project)).await?,
            isolated: true,
        });
    }
    let root = top(Path::new(project)).await?;
    Ok(Repo {
        project: root.clone(),
        root,
        isolated: false,
    })
}

async fn git_dir(path: &Path) -> Result<PathBuf, String> {
    Ok(git(path, &["rev-parse", "--absolute-git-dir"])
        .await?
        .into())
}

fn operation(dir: &Path) -> bool {
    [
        "rebase-merge",
        "rebase-apply",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "sequencer",
        "BISECT_START",
    ]
    .iter()
    .any(|file| dir.join(file).exists())
}

async fn changes(path: &Path) -> Result<Vec<Change>, String> {
    let raw = git(
        path,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ],
    )
    .await?;
    raw.split_terminator('\0')
        .map(|entry| {
            let status = entry.get(..2).ok_or("无效的 Git 状态")?;
            Ok(Change {
                path: entry.get(3..).ok_or("无效的文件名")?.into(),
                status: status.into(),
                conflict: matches!(status, "DD" | "AU" | "UD" | "UA" | "DU" | "AA" | "UU"),
                added: None,
                removed: None,
            })
        })
        .collect()
}

async fn summary(r: &Repo) -> Result<Summary, String> {
    let path = &r.root;
    let source = git(path, &["rev-parse", "--verify", "HEAD"]).await?;
    let target = git(&r.project, &["rev-parse", "--verify", "HEAD"]).await?;
    let name = git(path, &["branch", "--show-current"]).await?;
    let branch = git(&r.project, &["branch", "--show-current"]).await?;
    let dir = git_dir(path).await?;
    let dest = git_dir(&r.project).await?;
    let merging = if dir.join("MERGE_HEAD").exists() {
        Some(git(path, &["rev-parse", "--verify", "MERGE_HEAD"]).await?)
    } else {
        None
    };
    let blocked = if operation(&dir) || operation(&dest) || dest.join("MERGE_HEAD").exists() {
        Some("仓库已有 Git 操作，请先在终端完成".into())
    } else if branch.is_empty() {
        Some("项目处于分离 HEAD 状态，请先切换到目标分支".into())
    } else if r.isolated && !changes(&r.project).await?.is_empty() {
        Some("目标项目有未提交文件，请先提交或暂存到 stash".into())
    } else {
        None
    };
    let changes = changes(path).await?;
    let staged = if changes
        .iter()
        .any(|c| !c.conflict && !c.status.starts_with([' ', '?']))
        && !changes.iter().any(|c| c.conflict)
    {
        Some(
            git(
                path,
                &[
                    "diff",
                    "--cached",
                    "--raw",
                    "--no-abbrev",
                    "-z",
                    "--no-renames",
                    "--",
                ],
            )
            .await?,
        )
    } else {
        None
    };
    let range = format!("{target}...{source}");
    let counts = git(path, &["rev-list", "--left-right", "--count", &range, "--"]).await?;
    let (behind, ahead) = counts.split_once('\t').ok_or("无法读取提交数量")?;
    let commits = git(
        path,
        &[
            "log",
            "-30",
            "--format=%h %s",
            &format!("{target}..{source}"),
            "--",
        ],
    )
    .await?;
    let diff = git(
        path,
        &["diff", "--numstat", "-z", "--no-renames", &range, "--"],
    )
    .await?;
    let files = diff
        .split_terminator('\0')
        .map(|line| {
            let mut parts = line.splitn(3, '\t');
            Ok::<_, String>(Change {
                added: parts.next().and_then(|s| s.parse().ok()),
                removed: parts.next().and_then(|s| s.parse().ok()),
                path: parts.next().ok_or("无效的 Git 差异")?.into(),
                status: String::new(),
                conflict: false,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Summary {
        heads: Heads {
            source,
            target,
            branch,
            merging,
        },
        root: path.clone(),
        changes,
        files,
        name,
        commits,
        behind: behind.parse().map_err(|_| "无效提交数")?,
        ahead: ahead.parse().map_err(|_| "无效提交数")?,
        blocked,
        staged,
    })
}

#[tauri::command]
pub async fn task_delivery(
    app: tauri::AppHandle,
    session_id: String,
    project: String,
) -> Result<Summary, String> {
    summary(&repo(&app, &session_id, &project).await?).await
}

#[tauri::command]
pub async fn task_patch(
    app: tauri::AppHandle,
    session_id: String,
    project: String,
    path: String,
    kind: String,
) -> Result<String, String> {
    let r = repo(&app, &session_id, &project).await?;
    let s = summary(&r).await?;
    let files = if kind == "branch" {
        &s.files
    } else {
        &s.changes
    };
    let entry = files
        .iter()
        .find(|c| c.path == path)
        .ok_or("变更已更新，请刷新")?;
    if entry.status == "??" {
        return Ok("未跟踪文件，请在编辑器查看。".into());
    }
    let mut args = vec![
        "--literal-pathspecs",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
    ];
    let range = format!("{}...{}", s.heads.target, s.heads.source);
    match kind.as_str() {
        "branch" => args.push(&range),
        "staged" => args.push("--cached"),
        "working" => {}
        _ => return Err("无效的比较范围".into()),
    }
    args.extend(["--", &path]);
    let text = git(&r.root, &args).await?;
    let mut preview: String = text.chars().take(100_000).collect();
    if preview.len() < text.len() {
        preview.push_str("\n…预览已截断");
    }
    Ok(preview)
}

#[derive(Deserialize)]
pub struct Request {
    heads: Heads,
    action: String,
    value: String,
    staged: Option<String>,
}

async fn apply(r: &Repo, req: Request) -> Result<String, String> {
    if !r.isolated {
        return Err("仅独立任务可操作分支".into());
    }
    let s = summary(r).await?;
    if req.heads != s.heads {
        return Err("分支已变化，请重新核对".into());
    }
    let path = &r.root;
    let action = req.action.as_str();
    let value = req.value.as_str();
    let h = &s.heads;
    if operation(&git_dir(path).await?) {
        return Err("请先完成任务目录中的 Git 操作".into());
    }
    if action == "abort" && h.merging.is_some() {
        git(path, &["merge", "--abort"]).await?;
        return Ok("已中止任务目录中的合并".into());
    }
    if h.merging.as_ref().is_some_and(|v| v != &h.target) {
        return Err("正在合并的提交与目标不一致，请在终端处理或中止合并".into());
    }
    match action {
        "stage" | "unstage" | "ours" | "theirs" | "resolved" => {
            let file = s
                .changes
                .iter()
                .find(|c| c.path == value)
                .ok_or("文件状态已变化")?;
            if file.conflict != matches!(action, "ours" | "theirs" | "resolved") {
                return Err("冲突状态已变化".into());
            }
            if file.conflict && h.merging.is_none() {
                return Err("请在终端处理此类冲突".into());
            }
            let mut args = vec!["--literal-pathspecs"];
            match action {
                "ours" | "theirs" => args.extend([
                    "restore",
                    if action == "ours" {
                        "--source=HEAD"
                    } else {
                        "--source=MERGE_HEAD"
                    },
                    "--staged",
                    "--worktree",
                ]),
                "unstage" => args.extend(["restore", "--staged"]),
                _ => {
                    if action == "resolved" {
                        git(
                            path,
                            &["--literal-pathspecs", "diff", "--check", "--", value],
                        )
                        .await?;
                    }
                    args.push("add");
                }
            }
            args.extend(["--", value]);
            git(path, &args).await?;
            return Ok("文件状态已更新".into());
        }
        "commit"
            if h.merging.is_none()
                && !value.trim().is_empty()
                && s.staged.is_some()
                && s.staged == req.staged =>
        {
            git(path, &["commit", "-m", value]).await?;
            return Ok("已提交暂存内容到任务分支".into());
        }
        "continue"
            if h.merging.is_some()
                && !s.changes.iter().any(|f| f.conflict)
                && s.staged == req.staged =>
        {
            git(path, &["commit", "--no-edit"]).await?;
        }
        "merge" if h.merging.is_none() && s.ahead > 0 => {
            if let Some(reason) = s.blocked {
                return Err(reason);
            }
            if !s.changes.is_empty() {
                return Err("请先提交或处理任务目录的修改".into());
            }
            if s.behind > 0 {
                let result = git(
                    path,
                    &[
                        "-c",
                        "rerere.enabled=false",
                        "merge",
                        "--no-edit",
                        "--no-overwrite-ignore",
                        &h.target,
                    ],
                )
                .await;
                if let Err(err) = result {
                    if git_dir(path).await?.join("MERGE_HEAD").exists() {
                        return Ok(
                            "合并暂停，请在任务目录处理冲突或检查提交错误。目标项目尚未更新。"
                                .into(),
                        );
                    }
                    return Err(err);
                }
            }
        }
        _ => return Err("当前状态不支持此操作，请刷新后重试".into()),
    }
    let next = summary(r).await?;
    if next.heads.target != h.target
        || next.heads.branch != h.branch
        || next.name != s.name
        || next.behind != 0
        || next.blocked.is_some()
        || !next.changes.is_empty()
        || next.heads.merging.is_some()
    {
        return Err("任务分支已更新，目标项目未更新。请检查分支与工作区后重试。".into());
    }
    git(
        &r.project,
        &[
            "merge",
            "--ff-only",
            "--no-overwrite-ignore",
            &next.heads.source,
        ],
    )
    .await?;
    if git(&r.project, &["rev-parse", "HEAD"]).await? != next.heads.source
        || git(&r.project, &["branch", "--show-current"]).await? != h.branch
    {
        return Err("目标分支未指向预期提交，请检查 Git 状态".into());
    }
    Ok(format!("已合并到 {}", h.branch))
}

#[tauri::command]
pub async fn apply_task_delivery(
    app: tauri::AppHandle,
    activity: State<'_, Arc<RunningAgentSessions>>,
    session_id: String,
    project: String,
    request: Request,
) -> Result<String, String> {
    let _lock = DELIVERY.lock().await;
    let _guard = activity.inner().begin_run(&session_id)?;
    let r = repo(&app, &session_id, &project).await?;
    apply(&r, request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    async fn act(r: &Repo, action: &str, value: &str) -> Result<String, String> {
        let s = summary(r).await?;
        apply(
            r,
            Request {
                heads: s.heads,
                staged: s.staged,
                action: action.into(),
                value: value.into(),
            },
        )
        .await
    }

    pub(super) async fn setup() -> (Repo, PathBuf) {
        let base = std::env::temp_dir().join(format!("delivery-{}", Uuid::new_v4()));
        let repo = base.join("main repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-b", "main"]).await.unwrap();
        git(&repo, &["config", "core.autocrlf", "false"])
            .await
            .unwrap();
        git(&repo, &["config", "user.name", "Test"]).await.unwrap();
        git(&repo, &["config", "user.email", "test@example.invalid"])
            .await
            .unwrap();
        git(&repo, &["config", "commit.gpgsign", "false"])
            .await
            .unwrap();
        fs::write(repo.join("a.txt"), "base\n").unwrap();
        git(&repo, &["add", "a.txt"]).await.unwrap();
        git(&repo, &["commit", "-m", "base"]).await.unwrap();
        let tree = create(&base, repo.to_str().unwrap(), &Uuid::new_v4().to_string())
            .await
            .unwrap();
        (
            Repo {
                root: tree.path.into(),
                project: repo,
                isolated: true,
            },
            base,
        )
    }

    #[tokio::test]
    async fn staged_review_fast_forward_and_guards() {
        let (r, base) = setup().await;
        let file = "中文 name.txt";
        fs::write(r.root.join(file), "hello\n").unwrap();
        act(&r, "stage", file).await.unwrap();
        act(&r, "unstage", file).await.unwrap();
        act(&r, "stage", file).await.unwrap();
        act(&r, "commit", "feature").await.unwrap();
        let s = summary(&r).await.unwrap();
        assert_eq!(s.files[0].path, file);
        assert_eq!(s.files[0].added, Some(1));
        assert_eq!(s.ahead, 1);
        fs::write(r.project.join("a.txt"), "local\n").unwrap();
        assert!(act(&r, "merge", "").await.is_err());
        assert_eq!(
            fs::read_to_string(r.project.join("a.txt")).unwrap(),
            "local\n"
        );
        git(&r.project, &["restore", "a.txt"]).await.unwrap();
        git(&r.project, &["switch", "-c", "other"]).await.unwrap();
        assert!(
            apply(
                &r,
                Request {
                    heads: s.heads,
                    action: "merge".into(),
                    value: String::new(),
                    staged: None
                }
            )
            .await
            .is_err()
        );
        assert!(!r.project.join(file).exists());
        act(&r, "merge", "").await.unwrap();
        assert_eq!(summary(&r).await.unwrap().ahead, 0);
        assert!(r.project.join(file).exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn conflict_abort_retry_resolve_and_continue() {
        let (r, base) = setup().await;
        for (path, text) in [(&r.root, "task\n"), (&r.project, "project\n")] {
            fs::write(path.join("a.txt"), text).unwrap();
            git(path, &["commit", "-am", "edit"]).await.unwrap();
        }
        act(&r, "merge", "").await.unwrap();
        assert!(summary(&r).await.unwrap().changes[0].conflict);
        assert_eq!(
            fs::read_to_string(r.project.join("a.txt")).unwrap(),
            "project\n"
        );
        act(&r, "abort", "").await.unwrap();
        assert_eq!(fs::read_to_string(r.root.join("a.txt")).unwrap(), "task\n");
        act(&r, "merge", "").await.unwrap();
        assert!(act(&r, "resolved", "a.txt").await.is_err());
        act(&r, "ours", "a.txt").await.unwrap();
        act(&r, "continue", "").await.unwrap();
        assert_eq!(
            fs::read_to_string(r.project.join("a.txt")).unwrap(),
            "task\n"
        );
        assert_eq!(summary(&r).await.unwrap().ahead, 0);
        fs::remove_dir_all(base).unwrap();
    }
}
