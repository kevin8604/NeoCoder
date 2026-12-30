# P0 安全与恢复闭环 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 修复权限、快照、检查点与会话隔离的真实断点，新增 `/rewind` 和聊天内 `!` Shell。

**Architecture:** 沙箱只做硬 allow/deny，ConfirmHook 统一负责人机确认；检查点用临时索引创建不移动 HEAD 的 Git 提交；`/rewind` 组合文件恢复与 transcript 截断；`!` Shell 复用 Agent 持久 PTY。所有会话加载统一走一个前端入口。

**Tech Stack:** Rust 2024、Tauri 2、tokio、serde、Git CLI、portable-pty、React、TypeScript、Vite。

**Spec:** `docs/superpowers/specs/2026-11-26-competitor-parity-design.md`

## Global Constraints

- 不提交、不推送、不部署，除非用户明确要求。
- 不修改 git config；提交身份只能一次性 `git -c` 传入。
- 不重写已有 Hook、终端或检查点框架，只补边界与接口。
- Rust 字符串截断必须按字符边界；PTY 与文件路径使用结构化值，不解析魔法字符串。
- 本地 Rust 门禁为 `cargo check --workspace --all-targets`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all --check`；`cargo test` 若被 Windows 4551 阻断，明确标注 CI-gated。
- 前端必须运行 `npm run build`；UI 改动必须启动 dev server 并在浏览器验证。
- 仓库存在并行会话：每个任务开始前重新读取目标文件并检查 mtime；不得覆盖无关未提交改动。

---

## 文件结构

| 文件 | 职责 |
| --- | --- |
| `src-tauri/src/agent/hooks.rs` | 统一路径提取、快照/诊断/回滚/变更事件、确认 Hook |
| `src-tauri/src/sandbox/mod.rs` | 硬边界与 confirm 只读判定 |
| `src-tauri/src/sandbox/tests.rs` | 路径/命令确认判定测试 |
| `src-tauri/src/agent/checkpoint.rs` | 不移动 HEAD 的检查点、安全恢复、对话边界字段 |
| `src-tauri/src/agent/mod.rs` | 创建检查点时记录持久化消息数，向 HookContext 传沙箱 |
| `src-tauri/src/commands/slash.rs` | `/rewind` Tauri 命令与模式校验 |
| `src-tauri/src/agent/slash.rs` | 注册 `/rewind` |
| `src-tauri/src/lib.rs` | 注册新 Tauri 命令 |
| `src-tauri/src/commands/shell.rs` | `!` Shell 命令、沙箱与 PTY 复用 |
| `src-tauri/src/agent/tools/run_terminal_session.rs` | 暴露结构化持久 PTY 执行接口 |
| `src-tauri/src/terminal.rs` | 支持首次启动 cwd |
| `src/hooks/useTauri.ts` | rewind/shell 类型与 API |
| `src/components/RewindDialog.tsx` | 检查点选择、模式与确认 UI |
| `src/components/ShellResultCard.tsx` | Shell 命令结果卡片 |
| `src/components/CommandOutputCard.tsx` | 命令输出联合类型增加 shell |
| `src/components/ChatPanel.tsx` | 命令路由、会话统一加载、事件按 session 过滤 |
| `src/styles/global.css` | rewind/shell UI 样式 |

---

### Task 1: 统一文件参数提取，修复快照链

**Files:**
- Modify: `src-tauri/src/agent/hooks.rs:14-55,193-251,398-413,837-865,1039-1050,1527-1573,1641-end`
- Test: `src-tauri/src/agent/hooks.rs` 内 `#[cfg(test)] mod tests`

**Interfaces:**
- Produces: `pub(crate) fn tool_path(args: &serde_json::Value) -> Option<&str>`
- Consumes: 现有 `SnapshotHook`、`AutoDiagnoseHook`、`ErrorPatternHook`、`AutoRollbackHook`、`FileChangeTrackerHook`

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn tool_path_accepts_both_schema_names() {
    assert_eq!(tool_path(&serde_json::json!({"file_path": "a.rs"})), Some("a.rs"));
    assert_eq!(tool_path(&serde_json::json!({"path": "b.rs"})), Some("b.rs"));
    assert_eq!(tool_path(&serde_json::json!({})), None);
}

#[tokio::test]
async fn snapshot_hook_captures_write_file_path_argument() {
    let dir = std::env::temp_dir().join(format!("neocoder-snapshot-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("note.txt");
    std::fs::write(&file, "before").unwrap();

    let mut ctx = make_test_ctx();
    ctx.project_path = Some(dir.to_string_lossy().into_owned());
    let args = serde_json::json!({"path": "note.txt", "contents": "after"});
    let result = SnapshotHook.pre_tool("write_file", &args, &ctx).await;
    assert!(matches!(result, HookResult::Continue));

    let key = crate::agent::utils::resolve_path(Some(&dir.to_string_lossy()), "note.txt")
        .to_string_lossy().to_string();
    assert_eq!(ctx.file_snapshots.lock().unwrap().get(&key).map(String::as_str), Some("before"));
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p neocoder snapshot_hook_captures_write_file_path_argument -- --nocapture`

Expected: 若本机可运行测试，FAIL 于快照 map 为空；若触发 Windows 4551，记录阻断并继续以 `cargo check --tests` 验证编译。

- [ ] **Step 3: 实现统一提取并替换五个 Hook 的读取点**

```rust
pub(crate) fn tool_path(args: &serde_json::Value) -> Option<&str> {
    args.get("file_path")
        .or_else(|| args.get("path"))
        .and_then(serde_json::Value::as_str)
}
```

SnapshotHook：

```rust
let Some(raw_path) = tool_path(args) else {
    return HookResult::Continue;
};
```

AutoDiagnoseHook：

```rust
if matches!(tc.name.as_str(), "write_file" | "edit" | "append_file")
    && let Some(raw_path) = tool_path(&tc.arguments)
{
    let resolved = crate::agent::utils::resolve_path(ctx.project_path.as_deref(), raw_path);
    modified_files.push(resolved.to_string_lossy().to_string());
}
```

ErrorPatternHook / AutoRollbackHook / FileChangeTrackerHook 同样用 `tool_path(args)` 替换 `args.get("file_path")`；FileChangeTracker 在缺失路径时直接返回，不再发送空 path 事件。

- [ ] **Step 4: 运行测试与静态门禁**

Run:

```bash
cargo test -p neocoder tool_path_accepts_both_schema_names snapshot_hook_captures_write_file_path_argument -- --nocapture
cargo check --workspace --all-targets
```

Expected: 测试 PASS；本机 4551 时明确记录 CI-gated，check PASS。

---

### Task 2: 权限决策闭环

**Files:**
- Modify: `src-tauri/src/sandbox/mod.rs:127-182,329-373`
- Modify: `src-tauri/src/sandbox/tests.rs`
- Modify: `src-tauri/src/agent/hooks.rs:44-55,253-384,1597-1639`
- Modify: `src-tauri/src/agent/mod.rs:493-603`
- Modify: `src-tauri/src/agent/tools/run_terminal_command.rs:18-25`
- Modify: `src-tauri/src/agent/tools/run_terminal_session.rs:183-190`

**Interfaces:**
- Produces:
  - `SandboxChecker::requires_path_confirmation(&self, path: &Path, project_path: Option<&str>) -> Option<String>`
  - `SandboxChecker::requires_command_confirmation(&self, command: &str) -> Option<String>`
  - `ConfirmHook::confirmation_reason(tool_name: &str, args: &serde_json::Value, sandbox: Option<&SandboxChecker>, project_path: Option<&str>) -> Option<String>`
- Consumes: `HookContext.sandbox: Option<Arc<SandboxChecker>>`

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn confirm_path_is_a_decision_not_a_sandbox_error() {
    let dir = std::env::temp_dir().join(format!("neocoder-confirm-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let checker = SandboxChecker::new(SandboxConfig {
        permissions: PermissionRules {
            confirm_write_paths: vec![dir.to_string_lossy().into_owned()],
            ..Default::default()
        },
        ..Default::default()
    }, None);

    let file = dir.join("a.txt");
    assert!(checker.check_path(&file, None, true).is_ok());
    assert!(checker.requires_path_confirmation(&file, None).is_some());
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn confirm_command_is_a_decision_not_a_sandbox_error() {
    let checker = SandboxChecker::new(SandboxConfig {
        permissions: PermissionRules {
            confirm_commands: vec!["npm publish".into()],
            ..Default::default()
        },
        ..Default::default()
    }, None);
    assert!(checker.check_command("npm publish").is_ok());
    assert!(checker.requires_command_confirmation("npm publish").is_some());
    assert!(checker.requires_command_confirmation("cargo check").is_none());
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p neocoder confirm_path_is_a_decision_not_a_sandbox_error confirm_command_is_a_decision_not_a_sandbox_error -- --nocapture`

Expected: FAIL，方法不存在。

- [ ] **Step 3: 拆分硬检查与确认判定**

从 `check_path` 删除返回 `[CONFIRM_REQUIRED]` 的分支；从 `check_command` 删除返回 `[CONFIRM_REQUIRED]` 的分支。新增：

```rust
pub fn requires_path_confirmation(
    &self,
    path: &Path,
    project_path: Option<&str>,
) -> Option<String> {
    if self.config.mode == SandboxMode::Disabled {
        return None;
    }
    let canonical = self.canonicalize_safe(path);
    if self.path_is_auto_allowed(&canonical) {
        return None;
    }
    let _ = project_path;
    self.config.permissions.confirm_write_paths.iter().find_map(|raw| {
        let root = self.canonicalize_safe(Path::new(raw));
        canonical.starts_with(root).then(|| format!(
            "Path '{}' requires user confirmation before writing", path.display()
        ))
    })
}

pub fn requires_command_confirmation(&self, command: &str) -> Option<String> {
    if self.config.mode == SandboxMode::Disabled {
        return None;
    }
    let lower = command.to_lowercase();
    if self.command_is_auto_allowed(&lower) {
        return None;
    }
    self.config.permissions.confirm_commands.iter().find_map(|raw| {
        lower.contains(&raw.to_lowercase()).then(|| format!(
            "Command matches confirm pattern: '{}'", raw
        ))
    })
}
```

将 `auto_allow_paths` / `auto_allow_commands` 判断提为私有 helper，确保 confirm 判定与硬检查使用同一优先级。

- [ ] **Step 4: 把同一个沙箱传进 HookContext**

```rust
pub struct HookContext {
    // ...
    pub sandbox: Option<Arc<crate::sandbox::SandboxChecker>>,
}
```

`build_default_hooks` 增加 `sandbox: Option<Arc<SandboxChecker>>` 参数并写入 context；`AgentInstance::new` 传入 `Some(sandbox.clone())`。所有测试 context 构造补 `sandbox: None`。

- [ ] **Step 5: 统一 ConfirmHook 判定**

```rust
fn confirmation_reason(
    tool_name: &str,
    args: &serde_json::Value,
    sandbox: Option<&crate::sandbox::SandboxChecker>,
    project_path: Option<&str>,
) -> Option<String> {
    if matches!(tool_name, "delete_file" | "delete_directory" | "debug_run") {
        return Some(Self::build_description(tool_name, args));
    }
    if let Some(sandbox) = sandbox {
        if tool_name == "run_terminal_command" || tool_name == "run_terminal_session" {
            let command = args["command"].as_str().unwrap_or("");
            if let Some(reason) = sandbox.requires_command_confirmation(command) {
                return Some(format!("Execute command: {command}\n{reason}"));
            }
        }
        if matches!(tool_name,
            "write_file" | "edit" | "append_file" | "delete_file" |
            "delete_directory" | "create_directory")
            && let Some(raw) = tool_path(args)
        {
            let path = crate::agent::utils::resolve_path(project_path, raw);
            if let Some(reason) = sandbox.requires_path_confirmation(&path, project_path) {
                return Some(format!("{}: {}\n{}", tool_name, path.display(), reason));
            }
        }
    }
    None
}
```

`pre_tool` 先调用 `confirmation_reason`；`None` 直接 Continue，`Some` 走现有 60 秒确认通道。删除“无 AppHandle / 无 ConfirmAwaiters 就允许”的 fail-open：测试无 AppHandle 时返回 Deny，生产缺状态也 Deny。

- [ ] **Step 6: 验证**

Run:

```bash
cargo test -p neocoder sandbox::tests -- --nocapture
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
```

Expected: 测试 PASS 或本机 4551 明确记录；check/clippy PASS。浏览器后续验证 Settings 中 confirm 路径写入会弹窗且允许后成功。

---

### Task 3: 安全检查点与 `/rewind` 后端

**Files:**
- Modify: `src-tauri/src/agent/checkpoint.rs:14-22,39-156,202-end`
- Modify: `src-tauri/src/agent/mod.rs:2307-2358`
- Modify: `src-tauri/src/commands/slash.rs`（追加 rewind 命令）
- Modify: `src-tauri/src/lib.rs:490-500`
- Test: `src-tauri/src/agent/checkpoint.rs`

**Interfaces:**
- Produces:
  - `Checkpoint.message_count: Option<usize>`
  - `CheckpointManager::create_detached(...) -> Result<Checkpoint, String>`
  - `CheckpointManager::restore_worktree(...) -> Result<(), String>`
  - `#[tauri::command] rewind_session(session_id, iteration, mode, project_path) -> Result<RewindReport, String>`
  - `enum RewindMode { Code, Conversation, Both }`
  - `struct RewindReport { iteration: u32, mode: RewindMode, restored_files: usize, messages_after: usize }`

- [ ] **Step 1: 写失败测试**

```rust
#[tokio::test]
async fn detached_checkpoint_does_not_move_head_or_user_index() {
    let dir = std::env::temp_dir().join(format!("neocoder-ckpt-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    run_git(&dir, &["init"]);
    run_git(&dir, &["config", "user.email", "test@example.com"]);
    run_git(&dir, &["config", "user.name", "Test"]);
    std::fs::write(dir.join("tracked.txt"), "base\n").unwrap();
    run_git(&dir, &["add", "tracked.txt"]);
    run_git(&dir, &["commit", "-m", "base"]);

    std::fs::write(dir.join("tracked.txt"), "agent\n").unwrap();
    std::fs::write(dir.join("user-staged.txt"), "keep\n").unwrap();
    run_git(&dir, &["add", "user-staged.txt"]);
    let head_before = git_output(&dir, &["rev-parse", "HEAD"]);
    let staged_before = git_output(&dir, &["diff", "--cached", "--name-only"]);

    let manager = CheckpointManager::new(Some(dir.to_string_lossy().into_owned()));
    let cp = manager.create_detached(1, vec!["tracked.txt".into()], "test".into()).await.unwrap();
    assert!(cp.commit_hash.is_some());
    assert_eq!(git_output(&dir, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(git_output(&dir, &["diff", "--cached", "--name-only"]), staged_before);
    assert!(git_output(&dir, &["show", &format!("{}:tracked.txt", cp.commit_hash.unwrap())]).contains("agent"));
    std::fs::remove_dir_all(dir).unwrap();
}
```

测试辅助函数只在该测试模块内创建，执行 `git` 时 `.current_dir(&dir)`，检查每个 `Output.status`。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p neocoder detached_checkpoint_does_not_move_head_or_user_index -- --nocapture`

Expected: FAIL，`create_detached` 不存在。

- [ ] **Step 3: 实现临时索引检查点**

核心流程：

```rust
let index_dir = std::env::temp_dir().join(format!("neocoder-index-{}", uuid::Uuid::new_v4()));
std::fs::create_dir(&index_dir).map_err(|e| e.to_string())?;
let index_path = index_dir.join("index");
let mut git = tokio::process::Command::new("git");
git.current_dir(work_dir).env("GIT_INDEX_FILE", &index_path);

let head = git_output(&["rev-parse", "--verify", "HEAD"]).await.ok();
if head.is_some() {
    run(&["read-tree", "HEAD"]).await?;
} else {
    run(&["read-tree", "--empty"]).await?;
}
run(&["add", "--"]).args(&files).await?;
let tree = output(&["write-tree"]).await?;
let mut commit = tokio::process::Command::new("git");
commit.current_dir(work_dir).arg("commit-tree").arg(tree.trim());
if let Some(parent) = head.as_deref() {
    commit.arg("-p").arg(parent);
}
let output = commit.arg("-m").arg(commit_msg).output().await.map_err(|e| e.to_string())?;
let hash = String::from_utf8_lossy(&output.stdout).trim().to_string();
let _ = std::fs::remove_file(&index_path);
let _ = std::fs::remove_dir(&index_dir);
```

所有中间 `run` 检查退出码；任何失败都清理本次创建的索引目录并返回 stderr。`create` 保留为兼容入口并调用 `create_detached`，避免破坏现有调用。

- [ ] **Step 4: 安全恢复与对话边界**

```rust
pub struct Checkpoint {
    // ...
    #[serde(default)]
    pub message_count: Option<usize>,
}
```

恢复使用：

```rust
git restore --source <hash> --worktree -- <files>
```

恢复前运行 `git diff --cached --quiet -- <files>`；非零返回 `Err("目标文件包含用户已暂存改动，请先提交或 stash 后再恢复")`。不更新真实索引。

Agent 创建检查点时：

```rust
let message_count = if let Some(chat_state) = self.app.try_state::<crate::commands::chat::ChatState>() {
    let memory = chat_state.memory.read().await;
    memory.load_all_messages(&self.session_id).await.map(|m| m.len()).ok()
} else {
    None
};
let mut cp = manager.create_detached(...).await?;
cp.message_count = message_count;
```

- [ ] **Step 5: 实现 rewind 命令**

```rust
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RewindMode { Code, Conversation, Both }

#[derive(Debug, Serialize)]
pub struct RewindReport {
    pub iteration: u32,
    pub mode: RewindMode,
    pub restored_files: usize,
    pub messages_after: usize,
}

#[tauri::command]
pub async fn rewind_session(
    chat_state: State<'_, ChatState>,
    store: State<'_, crate::agent::checkpoint::CheckpointStore>,
    session_id: String,
    iteration: u32,
    mode: RewindMode,
    project_path: Option<String>,
) -> Result<RewindReport, String> {
    let checkpoint = { /* clone by session + iteration, error if absent */ };
    let mut messages_after = 0usize;
    let truncated_messages = if !matches!(mode, RewindMode::Code) {
        let count = checkpoint.message_count.ok_or("旧检查点没有对话边界，只能使用 code 模式")?;
        let memory = chat_state.memory.read().await;
        let mut messages = memory.memory_manager().load_all_messages(&session_id)?;
        messages.truncate(count.min(messages.len()));
        Some(messages)
    } else {
        None
    };
    if !matches!(mode, RewindMode::Conversation) {
        let manager = crate::agent::checkpoint::CheckpointManager::new(project_path);
        manager.restore_worktree(&checkpoint).await?;
    }
    if let Some(messages) = truncated_messages {
        messages_after = messages.len();
        let memory = chat_state.memory.write().await;
        memory.memory_manager().replace_messages(&session_id, &messages)?;
    }
    Ok(RewindReport { iteration, mode, restored_files: checkpoint.files.len(), messages_after })
}
```

先完成所有只读校验再写盘；实现时先 `restore_worktree`，再截断对话。若第二步失败，返回明确的部分完成错误，不宣称原子性。

- [ ] **Step 6: 注册命令并验证**

在 `src-tauri/src/lib.rs` 的 `generate_handler!` 注册 `commands::slash::rewind_session`；确认 `commands/mod.rs` 已导出 `slash`。

Run:

```bash
cargo test -p neocoder agent::checkpoint::tests -- --nocapture
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
```

Expected: 测试 PASS 或 4551 CI-gated；check/clippy PASS。

---

### Task 4: `/rewind` 注册表与对话框

**Files:**
- Modify: `src-tauri/src/agent/slash.rs:82-169`
- Modify: `src/hooks/useTauri.ts`
- Create: `src/components/RewindDialog.tsx`
- Modify: `src/components/ChatPanel.tsx`
- Modify: `src/styles/global.css`

**Interfaces:**
- Consumes: `listCheckpoints(sessionId)`、`checkpointDiff(sessionId, iteration, projectPath)`、`rewindSession(...)`
- Produces: `RewindMode = "code" | "conversation" | "both"`、`RewindReport`

- [ ] **Step 1: 注册命令**

```rust
spec(
    "rewind",
    "[iteration] [code|conversation|both]",
    "恢复检查点文件、对话或两者",
    CommandGroup::Session,
    false,
),
```

- [ ] **Step 2: 增加前端 API**

```ts
export type RewindMode = "code" | "conversation" | "both";

export interface RewindReport {
  iteration: number;
  mode: RewindMode;
  restored_files: number;
  messages_after: number;
}

export async function rewindSession(
  sessionId: string,
  iteration: number,
  mode: RewindMode,
  projectPath?: string,
): Promise<RewindReport> {
  if (!isTauri()) throw new Error("Rewind requires the desktop app");
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<RewindReport>("rewind_session", { sessionId, iteration, mode, projectPath });
}
```

- [ ] **Step 3: 新建对话框**

`RewindDialog` props：

```ts
interface RewindDialogProps {
  sessionId: string;
  projectPath?: string;
  initialIteration?: number;
  onClose: () => void;
  onRewound: (report: RewindReport) => Promise<void>;
}
```

行为：
- `useEffect` 调 `listCheckpoints`，按时间倒序；空状态显示“当前会话还没有检查点”。
- 默认选中 `initialIteration` 或最新检查点。
- 三个 radio/segmented button：`code` / `conversation` / `both`，默认 `both`。
- `checkpoint.message_count == null` 时禁用 `conversation` / `both`，并显示“旧检查点只能恢复文件”。
- 展示 `commit_hash.slice(0, 7)`、文件数、说明；确认按钮文案随模式变化。
- 提交时 `setBusy(true)`，调 `rewindSession`，成功 `await onRewound(report)` 后关闭；错误显示在对话框内。

- [ ] **Step 4: 接入 ChatPanel**

```tsx
const [rewindDialog, setRewindDialog] = useState<{ iteration?: number } | null>(null);
```

`runBuiltinCommand` 增加：

```ts
case "rewind": {
  const parts = trimmed.split(/\s+/).filter(Boolean);
  const iteration = parts[0] ? Number(parts[0]) : undefined;
  if (iteration !== undefined && (!Number.isInteger(iteration) || iteration < 0)) {
    notice("/rewind 的 iteration 必须是非负整数。", false);
    return;
  }
  const mode = parts[1]?.toLowerCase();
  if (mode && !["code", "conversation", "both"].includes(mode)) {
    notice("/rewind 模式只能是 code、conversation 或 both。", false);
    return;
  }
  setRewindDialog({ iteration });
  return;
}
```

渲染：

```tsx
{rewindDialog && (
  <RewindDialog
    sessionId={sessionId}
    projectPath={getEffectiveProjectPath() || undefined}
    initialIteration={rewindDialog.iteration}
    onClose={() => setRewindDialog(null)}
    onRewound={async (report) => {
      const persisted = await getSessionMessages(sessionId);
      setMessages(persisted.map((m) => ({ role: m.role as Message["role"], content: m.content })));
      setUsage(emptyUsage());
      pushCommandOutput(`/rewind ${report.iteration} ${report.mode}`, {
        kind: "notice",
        text: `已恢复到 iteration ${report.iteration}：${report.restored_files} 个文件，${report.messages_after} 条消息。`,
        ok: true,
      });
    }}
  />
)}
```

- [ ] **Step 5: 样式与验证**

新增 `.rewind-overlay`、`.rewind-dialog`、`.rewind-modes`、`.rewind-mode`、`.rewind-list`、`.rewind-item`、`.rewind-warning`、`.rewind-footer`；复用现有 modal 色彩 token，不写死新颜色。

Run: `npm run build`

Expected: PASS。浏览器打开聊天，输入 `/rewind`，验证列表、模式限制、确认与执行后消息刷新。

---

### Task 5: 复用持久 PTY 的 `!` Shell

**Files:**
- Modify: `src-tauri/src/terminal.rs:251-287`
- Modify: `src-tauri/src/agent/tools/run_terminal_session.rs`
- Create: `src-tauri/src/commands/shell.rs`
- Modify: `src-tauri/src/commands/mod.rs`
- Modify: `src-tauri/src/lib.rs`
- Modify: `src/hooks/useTauri.ts`
- Create: `src/components/ShellResultCard.tsx`
- Modify: `src/components/CommandOutputCard.tsx`
- Modify: `src/components/ChatPanel.tsx`
- Modify: `src/styles/global.css`

**Interfaces:**
- Produces:
  - `spawn_pty_in_dir(shell, rows, cols, cwd: Option<&str>) -> Result<PtyHandles, String>`
  - `run_in_session(session_id, command, cwd, timeout_secs) -> Result<SessionCommandResult, String>`
  - `#[tauri::command] run_shell_command(...) -> Result<ShellResult, String>`
  - `ShellResult { command, output, exit_code: Option<i32>, duration_ms: u128, timed_out: bool }`

- [ ] **Step 1: 为 PTY 增加 cwd，不破坏现有调用**

```rust
pub fn spawn_pty(shell: &str, rows: u16, cols: u16) -> Result<PtyHandles, String> {
    spawn_pty_in_dir(shell, rows, cols, None)
}

pub fn spawn_pty_in_dir(
    shell: &str,
    rows: u16,
    cols: u16,
    cwd: Option<&str>,
) -> Result<PtyHandles, String> {
    // existing openpty + CommandBuilder
    if let Some(cwd) = cwd.filter(|p| !p.trim().is_empty()) {
        cmd.cwd(cwd);
    }
    // existing spawn
}
```

`spawn_session(cwd: Option<&str>)` 调用新函数；`get_or_create_session(session_id, cwd)` 仅在首次创建时使用 cwd。

- [ ] **Step 2: 抽取结构化 PTY 执行接口**

```rust
pub struct SessionCommandResult {
    pub output: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
}

pub(crate) async fn run_in_session(
    session_id: &str,
    command: &str,
    cwd: Option<&str>,
    timeout_secs: u64,
) -> Result<SessionCommandResult, String> {
    let session = get_or_create_session(session_id, cwd)?;
    let mid = uuid::Uuid::new_v4().simple().to_string();
    send_command(&session, &mid, command)?;
    let started = std::time::Instant::now();
    let (raw_output, exit_code) = read_until_marker(&session, &mid, timeout_secs).await;
    Ok(SessionCommandResult {
        output: clean_pty_output(raw_output),
        exit_code,
        timed_out: exit_code.is_none(),
    })
}
```

`RunTerminalSession::execute` 调该接口并保留现有格式化输出；`clean_pty_output` 去掉命令回显和 marker 行，按字符边界截断到 50KB。

- [ ] **Step 3: 新增 Shell Tauri 命令**

```rust
#[derive(Debug, Serialize)]
pub struct ShellResult {
    pub command: String,
    pub output: String,
    pub exit_code: Option<i32>,
    pub duration_ms: u128,
    pub timed_out: bool,
}

#[tauri::command]
pub async fn run_shell_command(
    settings: State<'_, Arc<RwLock<AppSettings>>>,
    session_id: String,
    command: String,
    project_path: Option<String>,
    timeout_seconds: Option<u64>,
) -> Result<ShellResult, String> {
    let command = command.trim();
    if command.is_empty() {
        return Err("! 后需要输入命令".into());
    }
    let sandbox_config = settings.read().await.sandbox.clone();
    let sandbox = SandboxChecker::new(sandbox_config, None);
    sandbox.check_command(command)?;
    let timeout = timeout_seconds.unwrap_or(30).clamp(5, 300);
    let started = std::time::Instant::now();
    let result = crate::agent::tools::run_terminal_session::run_in_session(
        &format!("ui:{session_id}"), command, project_path.as_deref(), timeout,
    ).await?;
    crate::terminal::push_terminal_entry(command, &result.output, result.exit_code.unwrap_or(-1));
    Ok(ShellResult {
        command: command.to_string(),
        output: result.output,
        exit_code: result.exit_code,
        duration_ms: started.elapsed().as_millis(),
        timed_out: result.timed_out,
    })
}
```

在 `commands/mod.rs` 加 `pub mod shell;`，在 `lib.rs` 注册 `run_shell_command`。

- [ ] **Step 4: 前端 API 与结果卡片**

```ts
export interface ShellResult {
  command: string;
  output: string;
  exit_code: number | null;
  duration_ms: number;
  timed_out: boolean;
}

export async function runShellCommand(
  sessionId: string,
  command: string,
  projectPath?: string,
  timeoutSeconds?: number,
): Promise<ShellResult> {
  if (!isTauri()) throw new Error("Shell requires the desktop app");
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<ShellResult>("run_shell_command", {
    sessionId, command, projectPath, timeoutSeconds,
  });
}
```

`CommandOutput` 增加 `{ kind: "shell"; result: ShellResult }`；`ShellResultCard` 显示 `$ command`、`Exit 0` / `Exit N` / `Timed out`、耗时和 `<pre>` 输出。

- [ ] **Step 5: ChatPanel 拦截 `!`**

```ts
const [shellRunning, setShellRunning] = useState(false);

if (userMessage.startsWith("!")) {
  const command = userMessage.slice(1).trim();
  if (!command) {
    pushCommandOutput(userMessage, { kind: "notice", text: "! 后需要输入命令。", ok: false });
    return;
  }
  setShellRunning(true);
  try {
    const result = await runShellCommand(sessionId, command, getEffectiveProjectPath() || undefined);
    pushCommandOutput(userMessage, { kind: "shell", result });
  } catch (err) {
    pushCommandOutput(userMessage, { kind: "notice", text: String(err), ok: false });
  } finally {
    setShellRunning(false);
  }
  return;
}
```

`handleSend` 起始条件改为 `if (!input.trim() || streaming || shellRunning) return;`，composer placeholder 增加 `! command`。

- [ ] **Step 6: 验证**

Run:

```bash
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
npm run build
```

Expected: PASS。浏览器验证：
- `! pwd` / `! cd src` / `! pwd` 保持目录；
- 非零退出码正确显示；
- 空命令提示；
- 配置的硬危险命令被拒绝且不执行。

---

### Task 6: 会话状态与用量隔离

**Files:**
- Modify: `src/components/ChatPanel.tsx:1241-1367,1412-1422,2044-2069,2471-2500,2710-2727`

**Interfaces:**
- Produces: `loadSessionIntoPanel(id: string): Promise<void>` 作为唯一加载入口
- Consumes: `getSessionMessages`、`getSessionOverrides`

- [ ] **Step 1: 写前端回归检查清单**

当前仓库没有前端单测框架时，不新增依赖；用浏览器回归作为功能门禁，TypeScript build 作为静态门禁。检查清单：

1. 会话 A `/model model-a`、`/effort high`，切到 B 后徽标无覆盖。
2. 新建会话无覆盖；Fork 出的会话无覆盖。
3. `/resume A` 后徽标恢复 `model-a` / `high`。
4. 后台会话 B 发 ModelCall 时，A 的 `/usage` 不增加。

- [ ] **Step 2: 统一加载入口**

```ts
const loadSessionIntoPanel = useCallback(async (id: string) => {
  const msgs = await getSessionMessages(id);
  const ov = await getSessionOverrides(id);
  setSessionId(id);
  setMessages(msgs.map((m) => ({ role: m.role as Message["role"], content: m.content })));
  setTodoList([]);
  setFileChanges([]);
  setAgentLogs([]);
  setThinkingText("");
  setTrimNotice(null);
  setConfirmDialog(null);
  setSessionModelOverride(ov?.model ?? "");
  setSessionEffort(ov?.effort ?? "");
  setUsage(emptyUsage());
}, []);
```

`handleSwitchSession` 改为只调用该函数；`handleNewSession` 创建后调用该函数；Fork 分支也调用该函数。删除这三处各自直接 `setSessionId` / `setMessages` 的重复逻辑。

- [ ] **Step 3: 事件按当前 session 过滤**

```ts
const sessionIdRef = useRef(sessionId);
sessionIdRef.current = sessionId;
```

```ts
if (payload?.ModelCall) {
  if (payload.ModelCall.session_id !== sessionIdRef.current) return;
  setUsage((prev) => addModelCall(prev, payload.ModelCall!));
  return;
}

if (payload?.ConfirmRequest) {
  if (payload.ConfirmRequest.session_id !== sessionIdRef.current) return;
  setConfirmDialog(payload.ConfirmRequest);
  return;
}
```

- [ ] **Step 4: 构建与浏览器验证**

Run: `npm run build`

启动 dev server，按 Step 1 四项逐一操作；确认无控制台错误、无旧会话覆盖、用量不跨会话。

---

### Task 7: P0 整体验证与交付

**Files:**
- Modify: 仅修复验证发现的问题；不新增范围外重构。

- [ ] **Step 1: Rust 门禁**

```bash
cargo fmt --all
cargo fmt --all --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Expected: fmt/check/clippy PASS；`cargo test` 若本机 4551，列出未运行原因并标记 CI-gated，不得声称测试通过。

- [ ] **Step 2: 前端门禁**

```bash
npm run build
```

Expected: PASS。

- [ ] **Step 3: 浏览器黄金路径**

1. Agent 写入 confirm 路径：弹确认，允许成功，拒绝不写。
2. `write_file` / `append_file` / `delete_file` 后在 CheckpointPanel 看到对应文件快照/检查点。
3. `/rewind` 分别验证 code / conversation / both；旧检查点禁用对话模式。
4. `! pwd`、`! cd`、`! 非零命令`、危险命令拒绝。
5. 会话切换、新建、Fork、`/resume` 的模型/effort/用量隔离。

- [ ] **Step 4: 审查 diff**

```bash
git status --short
git diff --check
git diff --stat
```

确认没有密钥、临时索引、构建产物或无关文件进入变更；不提交、不推送。

---

## Self-Review

- 规格 §3.1 → Task 2；§3.2 → Task 1；§3.3/§3.4 → Task 3/4；§3.5 → Task 5；§3.6 → Task 6。
- P1/P2 不在本计划实现，避免把独立子系统塞进 P0。
- 所有新增接口在后续任务中名称一致：`rewind_session` / `rewindSession` / `RewindMode`；`run_shell_command` / `runShellCommand` / `ShellResult`；`tool_path` / `SessionCommandResult`。
- 计划不包含提交步骤，遵守“只有用户明确要求才提交”的项目约束。
