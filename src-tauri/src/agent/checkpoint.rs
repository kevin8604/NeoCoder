use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const GIT_TIMEOUT: Duration = Duration::from_secs(15);

/// Shared checkpoint store, keyed by session_id.
/// Managed as Tauri state for cross-command access.
pub type CheckpointStore =
    std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<Checkpoint>>>>;

/// Create a new empty CheckpointStore.
pub fn new_store() -> CheckpointStore {
    std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// A checkpoint representing the state of the project at a specific iteration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub iteration: u32,
    pub timestamp: i64,
    pub commit_hash: Option<String>,
    pub files: Vec<String>,
    pub description: String,
    /// Persisted transcript length when the checkpoint was taken. Legacy
    /// checkpoints have no conversation boundary and can only rewind code.
    #[serde(default)]
    pub message_count: Option<usize>,
}

/// Manages checkpoints for a single Agent session.
/// Thread-safe via interior mutability (Mutex).
pub struct CheckpointManager {
    checkpoints: Mutex<Vec<Checkpoint>>,
    project_path: Option<String>,
}

impl CheckpointManager {
    pub fn new(project_path: Option<String>) -> Self {
        Self {
            checkpoints: Mutex::new(Vec::new()),
            project_path,
        }
    }

    /// Compatibility entry point. Checkpoints never move HEAD or stage into the
    /// user's real index.
    pub async fn create(
        &self,
        iteration: u32,
        files: Vec<String>,
        description: String,
    ) -> Result<Checkpoint, String> {
        self.create_detached(iteration, files, description).await
    }

    /// Snapshot only `files` in a commit whose parent is HEAD, using an isolated
    /// temporary index. Non-Git projects retain the no-commit fallback.
    pub async fn create_detached(
        &self,
        iteration: u32,
        files: Vec<String>,
        description: String,
    ) -> Result<Checkpoint, String> {
        self.create_detached_in(iteration, files, description, &std::env::temp_dir())
            .await
    }

    async fn create_detached_in(
        &self,
        iteration: u32,
        files: Vec<String>,
        description: String,
        index_root: &Path,
    ) -> Result<Checkpoint, String> {
        let normalized = normalize_checkpoint_paths(self.project_path.as_deref(), &files)?;
        let timestamp = chrono::Utc::now().timestamp();
        let Some(work_dir) = self.project_path.as_deref() else {
            return self.record(iteration, timestamp, None, normalized, description);
        };
        if normalized.is_empty() {
            return self.record(iteration, timestamp, None, normalized, description);
        }
        if !Self::is_git_repo(work_dir).await? {
            return self.record(iteration, timestamp, None, normalized, description);
        }

        let root = resolve_project_root(work_dir)?;
        let temporary = TemporaryIndex::new(index_root)?;
        let index = temporary.0.join("index");
        let head_output = git_output(
            &root,
            &["rev-parse", "--verify", "--quiet", "HEAD"],
            Some(&index),
        )
        .await?;
        // `--quiet` exits 1 for an unborn branch. Other failures are errors,
        // not permission to silently degrade a Git checkpoint.
        let head = if head_output.status.success() {
            Some(decode_stdout(&head_output, "HEAD")?)
        } else if head_output.status.code() == Some(1) {
            None
        } else {
            return Err(git_error("resolve HEAD", &head_output));
        };

        if let Some(ref parent) = head {
            git_checked(&root, &["read-tree", parent], Some(&index), "read-tree").await?;
        } else {
            git_checked(&root, &["read-tree", "--empty"], Some(&index), "read-tree").await?;
        }
        let mut add = tokio::process::Command::new("git");
        add.arg("--literal-pathspecs")
            .arg("add")
            .arg("--")
            .args(&normalized)
            .current_dir(&root)
            .env("GIT_INDEX_FILE", &index);
        let add_output = run_command(add, "git add").await?;
        if !add_output.status.success() {
            return Err(git_error("git add", &add_output));
        }

        let tree_output = git_output(&root, &["write-tree"], Some(&index)).await?;
        if !tree_output.status.success() {
            return Err(git_error("write-tree", &tree_output));
        }
        let tree = decode_stdout(&tree_output, "write-tree")?;
        let mut commit = tokio::process::Command::new("git");
        commit
            .args([
                "-c",
                "user.name=NeoCoder",
                "-c",
                "user.email=neocoder@localhost",
            ])
            .arg("commit-tree")
            .arg(&tree)
            .current_dir(&root);
        if let Some(ref parent) = head {
            commit.arg("-p").arg(parent);
        }
        commit.arg("-m").arg(format!(
            "checkpoint: iteration {} - {}",
            iteration, description
        ));
        let output = run_command(commit, "git commit-tree").await?;
        if !output.status.success() {
            return Err(git_error("git commit-tree", &output));
        }
        let commit_hash = Some(decode_stdout(&output, "commit-tree")?);
        self.record(iteration, timestamp, commit_hash, normalized, description)
    }

    fn record(
        &self,
        iteration: u32,
        timestamp: i64,
        commit_hash: Option<String>,
        files: Vec<String>,
        description: String,
    ) -> Result<Checkpoint, String> {
        let checkpoint = Checkpoint {
            iteration,
            timestamp,
            commit_hash,
            files,
            description,
            message_count: None,
        };
        let mut cps = self.checkpoints.lock().unwrap_or_else(|e| e.into_inner());
        cps.push(checkpoint.clone());
        Ok(checkpoint)
    }

    /// Compatibility entry point used by the existing checkpoint UI.
    pub async fn restore(&self, checkpoint: &Checkpoint) -> Result<(), String> {
        self.restore_worktree(checkpoint).await
    }

    /// Read-only validation shared with `/rewind` preflight.
    pub async fn preflight_restore(&self, checkpoint: &Checkpoint) -> Result<(), String> {
        let (root, files) = restore_targets(self.project_path.as_deref(), checkpoint)?;
        let hash = checkpoint
            .commit_hash
            .as_deref()
            .ok_or("Checkpoint has no commit hash, cannot restore")?;
        // The pathspec list is part of the same literal-pathspec command.
        let mut cmd = tokio::process::Command::new("git");
        cmd.arg("--literal-pathspecs")
            .arg("diff")
            .arg("--cached")
            .arg("--quiet")
            .arg("--")
            .args(&files)
            .current_dir(&root);
        let diff = run_command(cmd, "git diff --cached").await?;
        if diff.status.code() == Some(1) {
            return Err("目标文件包含用户已暂存改动，请先提交或 stash 后再恢复".to_string());
        }
        if !diff.status.success() {
            return Err(git_error("git diff --cached", &diff));
        }
        // Validate the source without touching either index or worktree.
        git_checked(
            &root,
            &["cat-file", "-e", &format!("{hash}^{{commit}}")],
            None,
            "validate checkpoint commit",
        )
        .await?;
        Ok(())
    }

    /// Restore only the worktree, never HEAD or the real index.
    pub async fn restore_worktree(&self, checkpoint: &Checkpoint) -> Result<(), String> {
        self.preflight_restore(checkpoint).await?;
        let (root, files) = restore_targets(self.project_path.as_deref(), checkpoint)?;
        let hash = checkpoint
            .commit_hash
            .as_deref()
            .ok_or("Checkpoint has no commit hash, cannot restore")?;
        let mut cmd = tokio::process::Command::new("git");
        cmd.arg("--literal-pathspecs")
            .arg("restore")
            .arg("--source")
            .arg(hash)
            .arg("--worktree")
            .arg("--")
            .args(&files)
            .current_dir(&root);
        let output = run_command(cmd, "git restore --worktree").await?;
        if !output.status.success() {
            return Err(git_error("git restore --worktree", &output));
        }
        Ok(())
    }

    /// List all checkpoints.
    pub fn list(&self) -> Vec<Checkpoint> {
        let cps = self.checkpoints.lock().unwrap_or_else(|e| e.into_inner());
        cps.clone()
    }

    /// Get the latest checkpoint.
    pub fn latest(&self) -> Option<Checkpoint> {
        let cps = self.checkpoints.lock().unwrap_or_else(|e| e.into_inner());
        cps.last().cloned()
    }

    /// A failed probe inside a repository is an error, not a non-Git fallback.
    async fn is_git_repo(work_dir: &str) -> Result<bool, String> {
        let root = resolve_project_root(work_dir)?;
        let output = git_output(&root, &["rev-parse", "--is-inside-work-tree"], None).await?;
        if output.status.success() {
            let value = decode_stdout(&output, "is-inside-work-tree")?;
            return Ok(value == "true");
        }
        if has_git_marker(&root) {
            Err(git_error("git rev-parse", &output))
        } else {
            Ok(false)
        }
    }
}

/// The shared path contract for create, restore, and checkpoint diff. Hook
/// snapshot keys stay absolute; only persisted checkpoint pathspecs are relative.
pub(crate) fn normalize_checkpoint_paths(
    project_path: Option<&str>,
    files: &[String],
) -> Result<Vec<String>, String> {
    let Some(project_path) = project_path else {
        for file in files {
            validate_file_input(file)?;
        }
        return Ok(files.to_vec());
    };
    let base =
        std::env::current_dir().map_err(|e| format!("Cannot resolve current directory: {e}"))?;
    normalize_checkpoint_paths_at(Some(project_path), &base, files)
}

pub(crate) fn normalize_checkpoint_paths_at(
    project_path: Option<&str>,
    base: &Path,
    files: &[String],
) -> Result<Vec<String>, String> {
    let Some(project_path) = project_path else {
        for file in files {
            validate_file_input(file)?;
        }
        return Ok(files.to_vec());
    };
    let root = resolve_project_root_at(project_path, base)?;
    files
        .iter()
        .map(|file| normalize_checkpoint_path(&root, file))
        .collect()
}

pub(crate) fn resolve_project_root(project_path: &str) -> Result<PathBuf, String> {
    let base =
        std::env::current_dir().map_err(|e| format!("Cannot resolve current directory: {e}"))?;
    resolve_project_root_at(project_path, &base)
}

fn resolve_project_root_at(project_path: &str, base: &Path) -> Result<PathBuf, String> {
    if project_path.trim().is_empty() {
        return Err("Project path is blank".to_string());
    }
    let path = Path::new(project_path);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    };
    let canonical = std::fs::canonicalize(&absolute).map_err(|e| {
        format!(
            "Cannot canonicalize project root '{}': {e}",
            absolute.display()
        )
    })?;
    if canonical.to_str().is_none() {
        return Err("Project root is not valid UTF-8".to_string());
    }
    Ok(canonical)
}

fn validate_file_input(file: &str) -> Result<(), String> {
    if file.trim().is_empty() {
        return Err("Checkpoint file path is blank".to_string());
    }
    if file.contains('\0') {
        return Err("Checkpoint file path contains NUL".to_string());
    }
    Ok(())
}

fn normalize_checkpoint_path(root: &Path, file: &str) -> Result<String, String> {
    validate_file_input(file)?;
    let input = Path::new(file);
    #[cfg(windows)]
    if !input.is_absolute()
        && (input.has_root()
            || input
                .components()
                .any(|c| matches!(c, Component::Prefix(_))))
    {
        return Err("Checkpoint file path is not project-relative".to_string());
    }
    let target = if input.is_absolute() {
        input.to_path_buf()
    } else {
        // `PathBuf::join` normalizes `..` on Windows. Concatenate the raw
        // relative spelling so filesystem resolution, not lexical joining,
        // decides what the path means.
        let mut raw = root.as_os_str().to_os_string();
        raw.push(std::path::MAIN_SEPARATOR.to_string());
        raw.push(file);
        PathBuf::from(raw)
    };

    // Walk in filesystem order: canonicalizing each existing component before
    // considering a later `..` is essential for symlinks and junctions. Missing
    // components are retained for deleted-file snapshots, but a subsequent
    // `..` is ambiguous and therefore fails closed.
    let target_text = target
        .to_str()
        .ok_or("Checkpoint file path is not valid UTF-8")?;
    let mut resolved = PathBuf::new();
    let mut path_prefix = None;
    for component in target.components() {
        match component {
            Component::Prefix(prefix) => {
                path_prefix = Some(
                    prefix
                        .as_os_str()
                        .to_str()
                        .ok_or("Checkpoint file path is not valid UTF-8")?,
                );
                resolved.push(prefix.as_os_str());
            }
            Component::RootDir => {
                resolved.push(component.as_os_str());
                break;
            }
            _ => break,
        }
    }
    // `Components` normalizes `..`, so split the original text instead. Only
    // the already-extracted drive/root prefix is taken from `Components`.
    let remainder = target_text
        .strip_prefix(path_prefix.unwrap_or_default())
        .ok_or_else(|| format!("Cannot resolve checkpoint file '{}'", target.display()))?;
    let mut has_missing_component = false;
    for name in remainder.split(|c| c == '/' || (cfg!(windows) && c == '\\')) {
        if name.is_empty() || name == "." {
            continue;
        }
        if name == ".." {
            if has_missing_component {
                return Err(format!(
                    "Cannot resolve '..' after a missing component in checkpoint file '{}'",
                    target.display()
                ));
            }
            if !resolved.pop() {
                return Err(format!(
                    "Cannot resolve checkpoint file '{}'",
                    target.display()
                ));
            }
            continue;
        }
        let candidate = resolved.join(name);
        match std::fs::canonicalize(&candidate) {
            Ok(canonical) => resolved = canonical,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                resolved = candidate;
                has_missing_component = true;
            }
            Err(error) => {
                return Err(format!(
                    "Cannot resolve checkpoint file '{}': {error}",
                    target.display()
                ));
            }
        }
    }

    if resolved == *root {
        return Err("Checkpoint file path resolves to the project root".to_string());
    }
    if !resolved.starts_with(root) {
        return Err(format!(
            "Checkpoint file '{}' resolves outside the project",
            target.display()
        ));
    }
    git_relative_path(root, &resolved)
}

fn git_relative_path(root: &Path, target: &Path) -> Result<String, String> {
    let relative = target.strip_prefix(root).map_err(|_| {
        format!(
            "Checkpoint file '{}' is outside the project",
            target.display()
        )
    })?;
    if relative.as_os_str().is_empty() {
        return Err("Checkpoint file path resolves to the project root".to_string());
    }
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                let part = part
                    .to_str()
                    .ok_or("Checkpoint file path is not valid UTF-8")?;
                parts.push(part);
            }
            Component::CurDir => {}
            _ => return Err("Checkpoint file path is not project-relative".to_string()),
        }
    }
    if parts.is_empty() {
        return Err("Checkpoint file path resolves to the project root".to_string());
    }
    Ok(parts.join("/"))
}

fn restore_targets(
    project_path: Option<&str>,
    checkpoint: &Checkpoint,
) -> Result<(PathBuf, Vec<String>), String> {
    let project_path = project_path.ok_or("No project path set")?;
    let root = resolve_project_root(project_path)?;
    let canonical_project = root.to_str().ok_or("Project root is not valid UTF-8")?;
    let files = normalize_checkpoint_paths_at(Some(canonical_project), &root, &checkpoint.files)?;
    if files.is_empty() {
        return Err("Checkpoint has no files to restore".to_string());
    }
    Ok((root, files))
}

fn has_git_marker(root: &Path) -> bool {
    root.ancestors().any(|dir| dir.join(".git").exists())
}

struct TemporaryIndex(PathBuf);

impl TemporaryIndex {
    fn new(parent: &Path) -> Result<Self, String> {
        let path = parent.join(format!("neocoder-index-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path)
            .map_err(|e| format!("Cannot create temporary Git index directory: {e}"))?;
        Ok(Self(path))
    }
}

impl Drop for TemporaryIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn git_output(
    root: &Path,
    args: &[&str],
    index: Option<&Path>,
) -> Result<std::process::Output, String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args).current_dir(root);
    if let Some(index) = index {
        cmd.env("GIT_INDEX_FILE", index);
    }
    run_command(cmd, "git").await
}

async fn git_checked(
    root: &Path,
    args: &[&str],
    index: Option<&Path>,
    operation: &str,
) -> Result<(), String> {
    let output = git_output(root, args, index).await?;
    if output.status.success() {
        Ok(())
    } else {
        Err(git_error(operation, &output))
    }
}

async fn run_command(
    cmd: tokio::process::Command,
    operation: &str,
) -> Result<std::process::Output, String> {
    run_command_with_timeout(cmd, operation, GIT_TIMEOUT).await
}

async fn run_command_with_timeout(
    mut cmd: tokio::process::Command,
    operation: &str,
    timeout: Duration,
) -> Result<std::process::Output, String> {
    use tokio::io::AsyncReadExt;

    // Cancellation initiates termination before stack unwind. Tokio cannot await
    // reaping from Drop, so the runtime's child reaper handles that residual;
    // the explicit timeout path below both kills and awaits the child itself.
    cmd.kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to execute {operation}: {e}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("Failed to capture {operation} stdout"))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("Failed to capture {operation} stderr"))?;

    // Keep the Child borrowable so a timeout can explicitly kill and reap it.
    // Reading concurrently with waiting avoids filling either pipe buffer.
    let result = tokio::time::timeout(timeout, async {
        let (status, stdout, stderr) = tokio::join!(
            child.wait(),
            async move {
                let mut bytes = Vec::new();
                stdout.read_to_end(&mut bytes).await?;
                Ok::<_, std::io::Error>(bytes)
            },
            async move {
                let mut bytes = Vec::new();
                stderr.read_to_end(&mut bytes).await?;
                Ok::<_, std::io::Error>(bytes)
            },
        );
        Ok::<_, String>(std::process::Output {
            status: status.map_err(|e| format!("Failed to wait for {operation}: {e}"))?,
            stdout: stdout.map_err(|e| format!("Failed to read {operation} stdout: {e}"))?,
            stderr: stderr.map_err(|e| format!("Failed to read {operation} stderr: {e}"))?,
        })
    })
    .await;

    match result {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(error)) => Err(error),
        Err(_) => {
            let mut cleanup_errors = Vec::new();
            if let Err(error) = child.kill().await {
                cleanup_errors.push(format!("kill: {error}"));
            }
            if let Err(error) = child.wait().await {
                cleanup_errors.push(format!("reap: {error}"));
            }
            let mut message = format!("{operation} timed out");
            if !cleanup_errors.is_empty() {
                message.push_str(&format!(" (cleanup errors: {})", cleanup_errors.join("; ")));
            }
            Err(message)
        }
    }
}

fn decode_stdout(output: &std::process::Output, operation: &str) -> Result<String, String> {
    let stdout = std::str::from_utf8(&output.stdout)
        .map_err(|_| format!("{operation} returned non-UTF-8 output"))?
        .trim()
        .to_string();
    if stdout.is_empty() {
        return Err(format!("{operation} returned empty output"));
    }
    Ok(stdout)
}

fn git_error(operation: &str, output: &std::process::Output) -> String {
    format!(
        "{operation} failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

/// Extract the short commit hash from legacy git commit output.
#[cfg(test)]
fn extract_commit_hash(output: &str) -> Option<String> {
    for line in output.lines() {
        if line.starts_with('[')
            && let Some(close) = line.find(']')
        {
            let inner = &line[1..close];
            let parts: Vec<&str> = inner.split_whitespace().collect();
            if parts.len() >= 2 {
                return Some(parts[1].to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_checkpoint_store_create() {
        let store = new_store();
        let cp = Checkpoint {
            iteration: 0,
            timestamp: 12345,
            commit_hash: Some("abc123".to_string()),
            files: vec!["src/main.rs".to_string()],
            description: "Test checkpoint".to_string(),
            message_count: None,
        };

        {
            let mut s = store.lock().unwrap();
            s.entry("session1".to_string()).or_default().push(cp);
        }

        let s = store.lock().unwrap();
        let cps = s.get("session1").unwrap();
        assert_eq!(cps.len(), 1);
        assert_eq!(cps[0].iteration, 0);
        assert_eq!(cps[0].commit_hash.as_ref().unwrap(), "abc123");
    }

    #[test]
    fn test_checkpoint_store_empty_session() {
        let store = new_store();
        let s = store.lock().unwrap();
        assert!(s.get("nonexistent").is_none());
    }

    #[test]
    fn test_checkpoint_manager_list_empty() {
        let manager = CheckpointManager::new(None);
        assert!(manager.list().is_empty());
        assert!(manager.latest().is_none());
    }

    #[test]
    fn test_extract_commit_hash() {
        // Standard git commit output: "[main abc1234] message"
        let result = extract_commit_hash("[main abc1234] Test commit message");
        assert_eq!(result, Some("abc1234".to_string()));

        // No bracket line
        let result = extract_commit_hash("Some output without brackets");
        assert_eq!(result, None);
    }

    struct TestRepo(std::path::PathBuf);

    impl TestRepo {
        fn git(&self, args: &[&str]) -> String {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
                .args(args)
                .current_dir(&self.0)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        }

        fn init() -> Self {
            let dir = std::env::temp_dir().join(format!("neocoder-ckpt-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let repo = Self(dir);
            repo.git(&["init"]);
            repo
        }

        fn commit_base(&self, files: &[(&str, &str)]) {
            for (path, content) in files {
                let path = self.0.join(path);
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).unwrap();
                }
                std::fs::write(path, content).unwrap();
            }
            self.git(&["add", "--all"]);
            self.git(&["commit", "-m", "base"]);
        }

        fn directory_link(&self, link: &str, target: &Path) {
            let link = self.0.join(link);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let output = std::process::Command::new("cmd")
                    .args(["/D", "/S", "/C", "mklink", "/J"])
                    .raw_arg(format!("\"{}\" \"{}\"", link.display(), target.display()))
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "junction creation failed: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            #[cfg(not(windows))]
            std::os::unix::fs::symlink(target, link).unwrap();
        }
    }

    impl Drop for TestRepo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn checkpoint(iteration: u32, files: Vec<String>) -> Checkpoint {
        Checkpoint {
            iteration,
            timestamp: 0,
            commit_hash: None,
            files,
            description: "test".into(),
            message_count: None,
        }
    }

    #[tokio::test]
    async fn detached_checkpoint_does_not_move_head_or_user_index() {
        let repo = TestRepo::init();
        repo.commit_base(&[("tracked.txt", "base\n")]);
        std::fs::write(repo.0.join("tracked.txt"), "agent\n").unwrap();
        std::fs::write(repo.0.join("user-staged.txt"), "keep\n").unwrap();
        repo.git(&["add", "user-staged.txt"]);
        let head_before = repo.git(&["rev-parse", "HEAD"]);
        let index_before = repo.git(&["diff", "--cached"]);
        let index_bytes = std::fs::read(repo.0.join(".git/index")).unwrap();

        let manager = CheckpointManager::new(Some(repo.0.to_string_lossy().into_owned()));
        let cp = manager
            .create_detached(1, vec!["tracked.txt".into()], "test".into())
            .await
            .unwrap();

        assert!(cp.commit_hash.is_some());
        assert_eq!(repo.git(&["rev-parse", "HEAD"]), head_before);
        assert_eq!(repo.git(&["diff", "--cached"]), index_before);
        assert_eq!(
            std::fs::read(repo.0.join(".git/index")).unwrap(),
            index_bytes
        );
        assert_eq!(
            repo.git(&["show", &format!("{}:tracked.txt", cp.commit_hash.unwrap())]),
            "agent"
        );
    }

    #[tokio::test]
    async fn restore_worktree_preserves_head_and_index_and_refuses_staged_changes() {
        let repo = TestRepo::init();
        repo.commit_base(&[("tracked.txt", "base\n")]);
        let manager = CheckpointManager::new(Some(repo.0.to_string_lossy().into_owned()));
        let cp = manager
            .create(1, vec!["tracked.txt".into()], "snapshot".into())
            .await
            .unwrap();
        let head = repo.git(&["rev-parse", "HEAD"]);
        let index = repo.git(&["diff", "--cached"]);
        std::fs::write(repo.0.join("tracked.txt"), "later\n").unwrap();
        repo.git(&["add", "tracked.txt"]);
        let staged = repo.git(&["diff", "--cached"]);

        let err = manager.restore_worktree(&cp).await.unwrap_err();
        assert!(err.contains("暂存"), "{err}");
        assert_eq!(
            std::fs::read_to_string(repo.0.join("tracked.txt")).unwrap(),
            "later\n"
        );
        assert_eq!(repo.git(&["diff", "--cached"]), staged);

        repo.git(&["reset", "--hard", "HEAD"]);
        manager.restore(&cp).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.0.join("tracked.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "base\n"
        );
        assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(repo.git(&["diff", "--cached"]), index);
    }

    #[tokio::test]
    async fn absolute_and_deleted_file_inputs_are_stored_and_restored_relatively() {
        let repo = TestRepo::init();
        repo.commit_base(&[("nested/deleted.txt", "base\n")]);
        let absolute = repo.0.join("nested/deleted.txt");
        std::fs::remove_file(&absolute).unwrap();
        let manager = CheckpointManager::new(Some(repo.0.to_string_lossy().into_owned()));
        let cp = manager
            .create_detached(
                1,
                vec![absolute.to_string_lossy().into_owned()],
                "deleted".into(),
            )
            .await
            .unwrap();
        assert_eq!(cp.files, vec!["nested/deleted.txt"]);

        std::fs::write(&absolute, "later\n").unwrap();
        let mut absolute_cp = cp.clone();
        absolute_cp.files = vec![absolute.to_string_lossy().into_owned()];
        manager.restore_worktree(&absolute_cp).await.unwrap();
        assert!(
            !absolute.exists(),
            "restoring a deleted snapshot removes the file"
        );
        assert_eq!(repo.git(&["status", "--porcelain"]), "D nested/deleted.txt");
    }

    #[tokio::test]
    async fn pathspec_magic_filename_only_snapshots_itself() {
        let repo = TestRepo::init();
        repo.commit_base(&[("[ab].txt", "base\n"), ("a.txt", "base\n")]);
        std::fs::write(repo.0.join("[ab].txt"), "magic\n").unwrap();
        std::fs::write(repo.0.join("a.txt"), "bystander\n").unwrap();
        let manager = CheckpointManager::new(Some(repo.0.to_string_lossy().into_owned()));
        let cp = manager
            .create_detached(1, vec!["[ab].txt".into()], "literal".into())
            .await
            .unwrap();
        let hash = cp.commit_hash.unwrap();
        assert_eq!(repo.git(&["show", &format!("{hash}:[ab].txt")]), "magic");
        assert_eq!(repo.git(&["show", &format!("{hash}:a.txt")]), "base");
        assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "");
    }

    #[tokio::test]
    async fn parent_after_internal_directory_link_selects_the_real_target() {
        let repo = TestRepo::init();
        repo.commit_base(&[("file.txt", "root base\n"), ("a/file.txt", "target base\n")]);
        std::fs::create_dir_all(repo.0.join("a/b")).unwrap();
        repo.directory_link("link", &repo.0.join("a/b"));
        assert_eq!(
            std::fs::canonicalize(repo.0.join("link")).unwrap(),
            std::fs::canonicalize(repo.0.join("a/b")).unwrap()
        );
        std::fs::write(repo.0.join("a/file.txt"), "target agent\n").unwrap();
        std::fs::write(repo.0.join("file.txt"), "root bystander\n").unwrap();

        let manager = CheckpointManager::new(Some(repo.0.to_string_lossy().into_owned()));
        let cp = manager
            .create_detached(1, vec!["link/../file.txt".into()], "linked".into())
            .await
            .unwrap();

        assert_eq!(cp.files, vec!["a/file.txt"]);
        let hash = cp.commit_hash.unwrap();
        assert_eq!(
            repo.git(&["show", &format!("{hash}:a/file.txt")]),
            "target agent"
        );
        assert_eq!(
            repo.git(&["show", &format!("{hash}:file.txt")]),
            "root base"
        );
        assert_eq!(repo.git(&["diff", "--cached"]), "");

        let root = super::resolve_project_root(repo.0.to_str().unwrap()).unwrap();
        let forward_slash_absolute =
            format!("{}/link/../file.txt", repo.0.display()).replace('\\', "/");
        assert_eq!(
            super::normalize_checkpoint_path(&root, &forward_slash_absolute),
            Ok("a/file.txt".to_string())
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_root_and_drive_relative_aliases_are_not_project_relative() {
        let repo = TestRepo::init();
        repo.commit_base(&[("outside.txt", "root base\n")]);
        let root = super::resolve_project_root(repo.0.to_str().unwrap()).unwrap();
        for file in ["\\outside.txt", "C:outside.txt"] {
            assert!(
                super::normalize_checkpoint_path(&root, file).is_err(),
                "{file} must not be reinterpreted beneath the project root"
            );
        }
    }

    #[tokio::test]
    async fn parent_after_escaping_directory_link_is_rejected_without_snapshotting() {
        let repo = TestRepo::init();
        repo.commit_base(&[("file.txt", "root base\n")]);
        let outside =
            std::env::temp_dir().join(format!("neocoder-ckpt-outside-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(outside.join("a/b")).unwrap();
        std::fs::write(outside.join("a/file.txt"), "outside secret\n").unwrap();
        repo.directory_link("escape", &outside.join("a/b"));

        let manager = CheckpointManager::new(Some(repo.0.to_string_lossy().into_owned()));
        let result = manager
            .create_detached(1, vec!["escape/../file.txt".into()], "escape".into())
            .await;

        assert!(result.is_err(), "the real target is outside/a/file.txt");
        assert!(manager.list().is_empty());
        assert_eq!(
            std::fs::read_to_string(outside.join("a/file.txt")).unwrap(),
            "outside secret\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.0.join("file.txt")).unwrap(),
            "root base\n"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[tokio::test]
    async fn deleted_target_beneath_directory_link_uses_the_real_relative_path() {
        let repo = TestRepo::init();
        repo.commit_base(&[("a/b/deleted.txt", "target base\n")]);
        repo.directory_link("link", &repo.0.join("a/b"));
        std::fs::remove_file(repo.0.join("a/b/deleted.txt")).unwrap();

        let manager = CheckpointManager::new(Some(repo.0.to_string_lossy().into_owned()));
        let cp = manager
            .create_detached(1, vec!["link/deleted.txt".into()], "deleted".into())
            .await
            .unwrap();
        assert_eq!(cp.files, vec!["a/b/deleted.txt"]);

        std::fs::write(repo.0.join("a/b/deleted.txt"), "later\n").unwrap();
        manager.restore_worktree(&cp).await.unwrap();
        assert!(!repo.0.join("a/b/deleted.txt").exists());
        assert_eq!(repo.git(&["status", "--porcelain"]), "D a/b/deleted.txt");
    }

    #[tokio::test]
    async fn parent_after_missing_component_fails_closed() {
        let repo = TestRepo::init();
        repo.commit_base(&[("file.txt", "root base\n")]);
        let manager = CheckpointManager::new(Some(repo.0.to_string_lossy().into_owned()));

        let result = manager
            .create_detached(
                1,
                vec!["missing/../file.txt".into()],
                "ambiguous deleted path".into(),
            )
            .await;

        assert!(result.is_err());
        assert!(manager.list().is_empty());
        assert_eq!(
            std::fs::read_to_string(repo.0.join("file.txt")).unwrap(),
            "root base\n"
        );
    }

    #[tokio::test]
    async fn unsafe_checkpoint_paths_are_rejected() {
        let repo = TestRepo::init();
        repo.commit_base(&[("file.txt", "base\n")]);
        let manager = CheckpointManager::new(Some(repo.0.to_string_lossy().into_owned()));
        for files in [
            vec!["".into()],
            vec!["   ".into()],
            vec!["bad\0name".into()],
            vec![".".into()],
            vec!["../outside.txt".into()],
        ] {
            assert!(
                manager
                    .create_detached(1, files, "unsafe".into())
                    .await
                    .is_err()
            );
        }
        let outside = repo.0.parent().unwrap().join("outside.txt");
        assert!(
            manager
                .create_detached(
                    1,
                    vec![outside.to_string_lossy().into_owned()],
                    "unsafe".into()
                )
                .await
                .is_err()
        );
        let mut cp = checkpoint(1, vec!["../outside.txt".into()]);
        cp.commit_hash = Some(repo.git(&["rev-parse", "HEAD"]));
        assert!(manager.restore_worktree(&cp).await.is_err());
    }

    #[tokio::test]
    async fn git_failures_return_err_and_clean_temporary_indexes() {
        let repo = TestRepo::init();
        repo.commit_base(&[("file.txt", "base\n")]);
        std::fs::write(repo.0.join("file.txt"), "agent\n").unwrap();
        // An untracked, nonexistent pathspec makes git add fail after read-tree.
        let index_root = repo.0.join("temporary-indexes");
        std::fs::create_dir(&index_root).unwrap();
        let manager = CheckpointManager::new(Some(repo.0.to_string_lossy().into_owned()));
        let err = manager
            .create_detached_in(
                1,
                vec!["missing-checkpoint-target.txt".into()],
                "failure".into(),
                &index_root,
            )
            .await
            .unwrap_err();
        assert!(err.contains("git"), "{err}");
        assert_eq!(std::fs::read_dir(&index_root).unwrap().count(), 0);
        assert!(manager.list().is_empty());
    }

    #[tokio::test]
    async fn non_git_project_retains_no_commit_fallback() {
        let dir = std::env::temp_dir().join(format!("neocoder-plain-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("file.txt"), "content").unwrap();
        let manager = CheckpointManager::new(Some(dir.to_string_lossy().into_owned()));
        let cp = manager
            .create(
                1,
                vec![dir.join("file.txt").to_string_lossy().into_owned()],
                "plain".into(),
            )
            .await
            .unwrap();
        assert!(cp.commit_hash.is_none());
        assert_eq!(cp.files, vec!["file.txt"]);
        assert_eq!(cp.message_count, None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn relative_project_roots_use_the_supplied_base() {
        let repo = TestRepo::init();
        let root = super::resolve_project_root_at(
            repo.0.file_name().unwrap().to_str().unwrap(),
            repo.0.parent().unwrap(),
        )
        .unwrap();
        assert_eq!(root, repo.0.canonicalize().unwrap());
        let files = super::normalize_checkpoint_paths_at(
            Some(repo.0.file_name().unwrap().to_str().unwrap()),
            repo.0.parent().unwrap(),
            &[repo.0.join("file.txt").to_string_lossy().into_owned()],
        )
        .unwrap();
        assert_eq!(files, vec!["file.txt"]);
    }

    #[tokio::test]
    async fn unborn_head_uses_an_empty_temporary_index() {
        let repo = TestRepo::init();
        std::fs::write(repo.0.join("new.txt"), "new\n").unwrap();
        let manager = CheckpointManager::new(Some(repo.0.to_string_lossy().into_owned()));
        let cp = manager
            .create_detached(1, vec!["new.txt".into()], "initial".into())
            .await
            .unwrap();
        assert!(cp.commit_hash.is_some());
        let head = std::process::Command::new("git")
            .args(["rev-parse", "--verify", "HEAD"])
            .current_dir(&repo.0)
            .output()
            .unwrap();
        assert_eq!(head.status.code(), Some(128));
        assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "");
        assert_eq!(
            repo.git(&["show", &format!("{}:new.txt", cp.commit_hash.unwrap())]),
            "new"
        );
    }

    #[tokio::test]
    async fn unrelated_staged_changes_do_not_block_or_get_restored() {
        let repo = TestRepo::init();
        repo.commit_base(&[("target.txt", "base\n"), ("other.txt", "base\n")]);
        let manager = CheckpointManager::new(Some(repo.0.to_string_lossy().into_owned()));
        let cp = manager
            .create(1, vec!["target.txt".into()], "target".into())
            .await
            .unwrap();
        std::fs::write(repo.0.join("target.txt"), "later\n").unwrap();
        std::fs::write(repo.0.join("other.txt"), "user\n").unwrap();
        repo.git(&["add", "other.txt"]);
        let staged = repo.git(&["diff", "--cached"]);
        manager.restore_worktree(&cp).await.unwrap();
        assert_eq!(repo.git(&["diff", "--cached"]), staged);
        assert_eq!(
            std::fs::read_to_string(repo.0.join("other.txt")).unwrap(),
            "user\n"
        );
    }

    #[tokio::test]
    async fn restore_git_failure_is_not_reported_as_success() {
        let repo = TestRepo::init();
        repo.commit_base(&[("nested/file.txt", "base\n")]);
        let manager = CheckpointManager::new(Some(repo.0.to_string_lossy().into_owned()));
        let cp = manager
            .create(1, vec!["nested/file.txt".into()], "snapshot".into())
            .await
            .unwrap();
        // A required but unconfigured smudge filter makes restore fail after
        // all read-only preflight checks have passed.
        std::fs::write(
            repo.0.join(".gitattributes"),
            "nested/file.txt filter=fail\n",
        )
        .unwrap();
        repo.git(&["config", "filter.fail.required", "true"]);
        std::fs::write(repo.0.join("nested/file.txt"), "later\n").unwrap();
        let err = manager.restore_worktree(&cp).await.unwrap_err();
        assert!(err.contains("git restore"), "{err}");
        // Git may unlink the worktree file before a failing smudge filter; the
        // contract is to surface failure, not to claim a successful restore.
        assert!(!repo.0.join("nested/file.txt").exists());
    }

    #[test]
    fn git_timeout_child_side_effect() {
        let Ok(marker) = std::env::var("NEOCODER_TIMEOUT_TEST_MARKER") else {
            return;
        };
        let started = std::env::var("NEOCODER_TIMEOUT_TEST_STARTED").unwrap();
        std::fs::write(started, "started").unwrap();
        std::thread::sleep(Duration::from_millis(500));
        std::fs::write(marker, "too late").unwrap();
    }

    #[tokio::test]
    async fn git_timeout_kills_and_reaps_before_temporary_index_cleanup() {
        let dir = std::env::temp_dir().join(format!("neocoder-timeout-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let marker = dir.join("side-effect.txt");
        let started = dir.join("started.txt");
        let temporary = TemporaryIndex::new(&dir).unwrap();
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "agent::checkpoint::tests::git_timeout_child_side_effect",
                "--nocapture",
            ])
            .env("NEOCODER_TIMEOUT_TEST_MARKER", &marker)
            .env("NEOCODER_TIMEOUT_TEST_STARTED", &started)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());

        let error = run_command_with_timeout(child, "git timeout test", Duration::from_millis(200))
            .await
            .unwrap_err();
        assert!(error.contains("timed out"), "{error}");
        assert!(
            started.exists(),
            "the child must have started before timeout"
        );
        drop(temporary);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        tokio::time::sleep(Duration::from_millis(650)).await;
        assert!(
            !marker.exists(),
            "the timed-out child performed its delayed write"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_checkpoint_json_defaults_to_no_message_count() {
        let cp: Checkpoint = serde_json::from_str(
            r#"{"iteration":1,"timestamp":0,"commit_hash":null,"files":[],"description":"old"}"#,
        )
        .unwrap();
        assert_eq!(cp.message_count, None);
    }
}
