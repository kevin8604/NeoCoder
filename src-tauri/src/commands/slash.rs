//! Tauri surface for the built-in slash commands.
//!
//! The read-only commands (`/context`, `/cost`, `/usage`) intentionally have no
//! handler here: they render from the `ModelCall` events the frontend already
//! receives, so asking the model nothing and hitting disk nothing is free. This
//! module covers only what must touch persistence or the running config, plus
//! the shared registry accessors (`/help`, the composer menu).

use crate::agent::context;
use crate::agent::cost;
use crate::agent::slash::{self, Effort};
use crate::agent::token_count;
use crate::chat::{ChatMessage, Role};
use crate::commands::chat::{ChatState, SessionOverrides};
use crate::config::AppSettings;
use crate::llm;
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};
use tokio::sync::RwLock;

/// Patch a settings snapshot with this session's `/model` + `/effort` overrides.
///
/// Called on a *fresh clone of the global settings* per dispatch — that is what
/// keeps `Effort`'s budget multiplier from compounding across turns. Never call
/// this twice on the same snapshot.
pub(crate) fn apply_session_overrides(
    chat_state: &ChatState,
    session_id: &str,
    settings: &mut AppSettings,
) {
    let Ok(map) = chat_state.session_overrides.lock() else {
        return;
    };
    let Some(overrides) = map.get(session_id) else {
        return;
    };
    if let Some(model) = overrides
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        settings.chat_model = model.to_string();
    }
    if let Some(effort) = overrides.effort.as_deref().and_then(Effort::parse) {
        effort.apply(settings);
    }
}

fn lock_overrides(
    chat_state: &ChatState,
) -> Result<std::sync::MutexGuard<'_, std::collections::HashMap<String, SessionOverrides>>, String>
{
    chat_state
        .session_overrides
        .lock()
        .map_err(|e| format!("Overrides lock poisoned: {e}"))
}

/// Drop the entry once nothing is overridden, so a long-lived app does not
/// accumulate an empty map per session id.
fn prune_if_empty(map: &mut std::collections::HashMap<String, SessionOverrides>, session_id: &str) {
    let empty = map
        .get(session_id)
        .is_some_and(|o| o.model.is_none() && o.effort.is_none());
    if empty {
        map.remove(session_id);
    }
}

// ── Registry accessors ──────────────────────────────────────────────

#[tauri::command]
pub fn list_builtin_commands() -> Vec<slash::CommandSpec> {
    slash::builtin_commands()
}

#[tauri::command]
pub fn format_builtin_help(filter: Option<String>) -> String {
    slash::format_help(&filter.unwrap_or_default())
}

/// Price lookup so the frontend never carries a second pricing table.
#[tauri::command]
pub fn get_model_price(model: String) -> Option<cost::PricePerMtok> {
    cost::price_for(&model)
}

/// Context-window size from the same table the agent uses for its compaction
/// threshold — `/context` and the agent must never disagree about the ceiling.
#[tauri::command]
pub fn get_context_window(model: String) -> usize {
    crate::config::model_context_window(&model)
}

// ── /rename ─────────────────────────────────────────────────────────

#[tauri::command]
pub async fn rename_session(
    chat_state: State<'_, ChatState>,
    session_id: String,
    title: String,
) -> Result<String, String> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err("会话标题不能为空。用法：/rename <新标题>".to_string());
    }
    // Cap on a char boundary: titles are free-form and often CJK.
    let title: String = trimmed.chars().take(120).collect();
    let manager = {
        let memory = chat_state.memory.read().await;
        memory.memory_manager()
    };
    manager.update_session_title(&session_id, &title)?;
    Ok(title)
}

// ── /export ─────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct ExportedSession {
    pub path: String,
    pub message_count: usize,
    pub bytes: usize,
    pub title: String,
}

fn role_label(role: &Role) -> &'static str {
    match role {
        Role::User => "用户",
        Role::Assistant => "助手",
        Role::System => "系统",
        Role::Tool => "工具",
    }
}

/// Markdown transcript: one `##` section per message, empty messages skipped.
/// Pure, so the shape is stable regardless of who calls the command.
fn render_transcript(title: &str, session_id: &str, messages: &[ChatMessage]) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {title}\n\n"));
    out.push_str(&format!("- 会话 ID：`{session_id}`\n"));
    out.push_str(&format!(
        "- 导出时间：{}\n- 消息数：{}\n\n---\n\n",
        chrono::Utc::now().to_rfc3339(),
        messages.len()
    ));
    for msg in messages {
        let body = msg.content.trim();
        if body.is_empty() {
            continue;
        }
        out.push_str(&format!("## {}\n\n{body}\n\n", role_label(&msg.role)));
    }
    out
}

#[tauri::command]
pub async fn export_session(
    app: AppHandle,
    chat_state: State<'_, ChatState>,
    session_id: String,
    filename: Option<String>,
) -> Result<ExportedSession, String> {
    let manager = {
        let memory = chat_state.memory.read().await;
        memory.memory_manager()
    };
    let messages = manager.load_all_messages(&session_id)?;
    let title = manager
        .get_all_sessions()?
        .into_iter()
        .find(|s| s.id == session_id)
        .map(|s| s.title)
        .unwrap_or_else(|| session_id.clone());

    let markdown = render_transcript(&title, &session_id, &messages);
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join("exports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建导出目录失败: {e}"))?;
    let name = slash::safe_filename(&filename.unwrap_or_default(), &session_id);
    let path = dir.join(&name);
    std::fs::write(&path, &markdown).map_err(|e| format!("写入导出文件失败: {e}"))?;

    Ok(ExportedSession {
        path: path.display().to_string(),
        message_count: messages.len(),
        bytes: markdown.len(),
        title,
    })
}

// ── /compact ────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct CompactReport {
    pub compacted: bool,
    pub messages_before: usize,
    pub messages_after: usize,
    pub tokens_before: usize,
    pub tokens_after: usize,
    /// What the user should be told verbatim; the command never fails silently.
    pub note: String,
}

fn to_llm_message(msg: &ChatMessage) -> llm::ChatMessage {
    let role = match msg.role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::System => "system",
        Role::Tool => "tool",
    };
    // Same encoding the send path uses, so compaction sees exactly what the
    // model would have seen.
    let tool_calls = msg
        .tool_calls
        .as_ref()
        .map(|calls| serde_json::to_value(calls).unwrap_or(serde_json::Value::Null));
    llm::ChatMessage {
        role: role.to_string(),
        content: msg.content.clone(),
        images: None,
        tool_calls,
        tool_call_id: None,
    }
}

/// Persisted form after compaction: text roles only, no tool metadata. The
/// summary stands in for the compressed tool chain, and keeping a bare
/// assistant/tool pair would desynchronise them.
fn to_persisted_message(msg: &llm::ChatMessage) -> Option<ChatMessage> {
    let role = match msg.role.as_str() {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        "system" => Role::System,
        // Tool output is folded into the summary; a lone tool message has no
        // parent assistant once its tool_calls are dropped.
        _ => return None,
    };
    Some(ChatMessage {
        role,
        content: msg.content.clone(),
        tool_calls: None,
        images: None,
    })
}

#[tauri::command]
pub async fn compact_session_now(
    chat_state: State<'_, ChatState>,
    settings: State<'_, Arc<RwLock<AppSettings>>>,
    session_id: String,
    focus: Option<String>,
) -> Result<CompactReport, String> {
    let manager = {
        let memory = chat_state.memory.read().await;
        memory.memory_manager()
    };
    let persisted = manager.load_all_messages(&session_id)?;
    let messages_before = persisted.len();
    let mut snapshot = settings.read().await.clone();
    apply_session_overrides(chat_state.inner(), &session_id, &mut snapshot);

    let llm_messages: Vec<llm::ChatMessage> = persisted.iter().map(to_llm_message).collect();
    // Empty system prompt: here it only feeds the token arithmetic, and the
    // manual path forces compaction regardless of size.
    let tokens_before = token_count::estimate_total_tokens(&llm_messages, "", &snapshot.chat_model);

    let compacted = context::compact_now(
        &llm_messages,
        "",
        &snapshot.llm_provider,
        &snapshot.api_key,
        None,
        &snapshot.chat_model,
        focus.as_deref(),
    )
    .await?;

    let tokens_after = token_count::estimate_total_tokens(&compacted, "", &snapshot.chat_model);
    if compacted.len() >= messages_before {
        return Ok(CompactReport {
            compacted: false,
            messages_before,
            messages_after: messages_before,
            tokens_before,
            tokens_after: tokens_before,
            note: format!("未压缩：历史消息共 {messages_before} 条，还不足触发压缩所需的长度。"),
        });
    }

    let kept: Vec<ChatMessage> = compacted.iter().filter_map(to_persisted_message).collect();
    manager.replace_messages(&session_id, &kept)?;
    let removed = messages_before - kept.len();
    Ok(CompactReport {
        compacted: true,
        messages_before,
        messages_after: kept.len(),
        tokens_before,
        tokens_after,
        note: format!(
            "已压缩：{messages_before} → {} 条消息（去掉 {removed} 条），工具调用细节已并入摘要。",
            kept.len()
        ),
    })
}

// ── /model ──────────────────────────────────────────────────────────

/// Set or clear this session's model. Returns the effective model, or an empty
/// string when the override was cleared (the frontend then shows the global one).
#[tauri::command]
pub fn set_session_model(
    chat_state: State<'_, ChatState>,
    session_id: String,
    model: Option<String>,
) -> Result<String, String> {
    let mut map = lock_overrides(&chat_state)?;
    let overrides = map.entry(session_id.clone()).or_default();
    let result = match model
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
    {
        Some(model) => {
            overrides.model = Some(model.clone());
            model
        }
        None => {
            overrides.model = None;
            String::new()
        }
    };
    prune_if_empty(&mut map, &session_id);
    Ok(result)
}

#[derive(Debug, Serialize)]
pub struct SessionOverridesView {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub effort_levels: Vec<String>,
}

#[tauri::command]
pub fn get_session_overrides(
    chat_state: State<'_, ChatState>,
    session_id: String,
) -> Result<SessionOverridesView, String> {
    let map = lock_overrides(&chat_state)?;
    let overrides = map.get(&session_id).cloned().unwrap_or_default();
    Ok(SessionOverridesView {
        model: overrides.model,
        effort: overrides.effort,
        effort_levels: Effort::levels()
            .iter()
            .map(|e| e.as_str().to_string())
            .collect(),
    })
}

/// Set or clear this session's reasoning effort. Returns the canonical level,
/// or an empty string when cleared. Invalid levels error with the menu.
#[tauri::command]
pub fn set_session_effort(
    chat_state: State<'_, ChatState>,
    session_id: String,
    effort: Option<String>,
) -> Result<String, String> {
    let mut map = lock_overrides(&chat_state)?;
    let overrides = map.entry(session_id.clone()).or_default();
    let result = match effort.map(|e| e.trim().to_ascii_lowercase()) {
        Some(raw) if raw.is_empty() || raw == "clear" || raw == "reset" => {
            overrides.effort = None;
            String::new()
        }
        Some(raw) => {
            let parsed = Effort::parse(&raw).ok_or_else(|| {
                let levels = Effort::levels()
                    .iter()
                    .map(|e| e.as_str())
                    .collect::<Vec<_>>()
                    .join(" | ");
                format!("未知强度 `{raw}`。可选：{levels}")
            })?;
            overrides.effort = Some(parsed.as_str().to_string());
            parsed.as_str().to_string()
        }
        None => {
            overrides.effort = None;
            String::new()
        }
    };
    prune_if_empty(&mut map, &session_id);
    Ok(result)
}

// ── /memory and the `#` shortcut ────────────────────────────────────

/// Persist a one-line note without involving the model. `to_long_term` writes to
/// MEMORY.md (deduplicated by the memory layer); otherwise it lands in today's
/// daily note.
#[tauri::command]
pub async fn append_quick_memory(
    chat_state: State<'_, ChatState>,
    entry: String,
    to_long_term: Option<bool>,
) -> Result<String, String> {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return Err("记忆内容为空。用法：/memory <内容>".to_string());
    }
    let manager = {
        let memory = chat_state.memory.read().await;
        memory.memory_manager()
    };
    let destination = if to_long_term.unwrap_or(false) {
        manager.append_long_term("用户记录", trimmed)?;
        "MEMORY.md"
    } else {
        manager.append_note(trimmed)?;
        "今日笔记"
    };
    Ok(destination.to_string())
}

// ── /rewind ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RewindMode {
    Code,
    Conversation,
    Both,
}

#[derive(Debug, Serialize)]
pub struct RewindReport {
    pub iteration: u32,
    pub mode: RewindMode,
    pub restored_files: usize,
    pub messages_after: usize,
}

fn rewind_message_count(
    checkpoint: &crate::agent::checkpoint::Checkpoint,
    mode: RewindMode,
) -> Result<Option<usize>, String> {
    if mode == RewindMode::Code {
        Ok(None)
    } else {
        checkpoint
            .message_count
            .map(Some)
            .ok_or_else(|| "旧检查点没有对话边界，只能使用 code 模式".to_string())
    }
}

/// Production-shared rewind orchestration. The caller completes read-only
/// validation before entering; the reservation is acquired before the
/// transcript snapshot used for truncation is loaded.
async fn execute_rewind<
    Load,
    LoadFuture,
    Restore,
    RestoreFuture,
    Truncate,
    TruncateFuture,
    Count,
    CountFuture,
>(
    checkpoint: &crate::agent::checkpoint::Checkpoint,
    mode: RewindMode,
    activity: &Arc<crate::commands::chat::RunningAgentSessions>,
    session_id: &str,
    load_persisted: Load,
    restore: Restore,
    truncate: Truncate,
    persisted_count: Count,
) -> Result<RewindReport, String>
where
    Load: FnOnce() -> LoadFuture,
    LoadFuture: std::future::Future<Output = Result<Vec<ChatMessage>, String>>,
    Restore: FnOnce() -> RestoreFuture,
    RestoreFuture: std::future::Future<Output = Result<usize, String>>,
    Truncate: FnOnce(Vec<ChatMessage>) -> TruncateFuture,
    TruncateFuture: std::future::Future<Output = Result<(), String>>,
    Count: FnOnce() -> CountFuture,
    CountFuture: std::future::Future<Output = Result<usize, String>>,
{
    let message_count = rewind_message_count(checkpoint, mode)?;
    let _reservation = activity.begin_rewind(session_id, mode == RewindMode::Code)?;

    let truncated_messages = if let Some(count) = message_count {
        let mut messages = load_persisted().await?;
        messages.truncate(count.min(messages.len()));
        Some(messages)
    } else {
        None
    };

    let restored_files = if mode == RewindMode::Conversation {
        0
    } else {
        restore().await?
    };
    if let Some(messages) = truncated_messages {
        truncate(messages).await.map_err(|e| {
            if mode == RewindMode::Both {
                format!("文件已恢复，但对话截断持久化失败：{e}")
            } else {
                format!("对话截断持久化失败：{e}")
            }
        })?;
    }
    Ok(RewindReport {
        iteration: checkpoint.iteration,
        mode,
        restored_files,
        messages_after: persisted_count().await?,
    })
}

#[tauri::command]
pub async fn rewind_session(
    activity: State<'_, Arc<crate::commands::chat::RunningAgentSessions>>,
    chat_state: State<'_, ChatState>,
    store: State<'_, crate::agent::checkpoint::CheckpointStore>,
    session_id: String,
    iteration: u32,
    mode: RewindMode,
    project_path: Option<String>,
) -> Result<RewindReport, String> {
    let checkpoint = {
        let store = store.lock().unwrap_or_else(|e| e.into_inner());
        store
            .get(&session_id)
            .and_then(|cps| cps.iter().find(|cp| cp.iteration == iteration))
            .cloned()
            .ok_or_else(|| format!("No checkpoint found for iteration {iteration}"))?
    };
    // Clone the synchronous persistence manager out of the async lock; no file
    // I/O occurs while holding ConversationMemory's RwLock.
    let manager = {
        let memory = chat_state.memory.read().await;
        memory.memory_manager()
    };
    let checkpoint_manager = crate::agent::checkpoint::CheckpointManager::new(project_path);
    let manager = &*manager;
    let session_id = session_id.as_str();

    // All read-only validation precedes the reservation and every write.
    rewind_message_count(&checkpoint, mode)?;
    if mode != RewindMode::Conversation {
        checkpoint_manager.preflight_restore(&checkpoint).await?;
    }
    execute_rewind(
        &checkpoint,
        mode,
        activity.inner(),
        session_id,
        || async { manager.load_all_messages(session_id) },
        || async {
            checkpoint_manager.restore_worktree(&checkpoint).await?;
            Ok(checkpoint.files.len())
        },
        |messages| async move { manager.replace_messages(session_id, &messages) },
        // This is intentionally a fresh persisted read, including for code mode.
        || async { Ok(manager.load_all_messages(session_id)?.len()) },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cp(message_count: Option<usize>) -> crate::agent::checkpoint::Checkpoint {
        crate::agent::checkpoint::Checkpoint {
            iteration: 3,
            timestamp: 0,
            commit_hash: Some("hash".into()),
            files: vec!["file.txt".into()],
            description: "test".into(),
            message_count,
        }
    }

    fn messages(count: usize) -> Vec<ChatMessage> {
        (0..count)
            .map(|i| ChatMessage {
                role: if i % 2 == 0 {
                    Role::User
                } else {
                    Role::Assistant
                },
                content: format!("message {i}"),
                images: None,
                tool_calls: None,
            })
            .collect()
    }

    #[test]
    fn rewind_validation_rejects_legacy_conversation_boundaries() {
        for mode in [RewindMode::Conversation, RewindMode::Both] {
            let err = rewind_message_count(&cp(None), mode).unwrap_err();
            assert!(err.contains("旧检查点"), "{err}");
        }
        assert_eq!(rewind_message_count(&cp(None), RewindMode::Code), Ok(None));
    }

    #[tokio::test]
    async fn rewind_validation_precedes_reservation_and_writes() {
        let activity = Arc::new(crate::commands::chat::RunningAgentSessions::default());
        let error = execute_rewind(
            &cp(None),
            RewindMode::Conversation,
            &activity,
            "session",
            || async { panic!("must not load before boundary validation") },
            || async { panic!("must not restore before boundary validation") },
            |_| async { panic!("must not truncate before boundary validation") },
            || async { panic!("must not report success after validation failure") },
        )
        .await
        .unwrap_err();
        assert!(error.contains("旧检查点"), "{error}");
        drop(activity.begin_run("session").unwrap());
    }

    #[tokio::test]
    async fn rewind_modes_restore_before_truncating_and_report_persisted_count() {
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let activity = Arc::new(crate::commands::chat::RunningAgentSessions::default());
        let load_events = events.clone();
        let restore_events = events.clone();
        let truncate_events = events.clone();
        let count_events = events.clone();
        let report = execute_rewind(
            &cp(Some(2)),
            RewindMode::Both,
            &activity,
            "session",
            || async move {
                load_events.borrow_mut().push("load");
                Ok(messages(5))
            },
            || async move {
                restore_events.borrow_mut().push("restore");
                Ok(1)
            },
            |messages| async move {
                truncate_events.borrow_mut().push("truncate");
                assert_eq!(messages.len(), 2);
                Ok(())
            },
            || async move {
                count_events.borrow_mut().push("reload");
                Ok(99)
            },
        )
        .await
        .unwrap();
        assert_eq!(
            events.borrow().as_slice(),
            &["load", "restore", "truncate", "reload"]
        );
        assert_eq!(report.messages_after, 99);
        assert_eq!(report.restored_files, 1);
    }

    #[tokio::test]
    async fn code_rewind_never_truncates_and_conversation_never_restores() {
        let activity = Arc::new(crate::commands::chat::RunningAgentSessions::default());
        let code = execute_rewind(
            &cp(Some(1)),
            RewindMode::Code,
            &activity,
            "session",
            || async { panic!("code mode does not need a truncation snapshot") },
            || async { Ok(1) },
            |_| async { panic!("code mode must not truncate") },
            || async { Ok(99) },
        )
        .await
        .unwrap();
        assert_eq!(code.messages_after, 99);
        let conversation = execute_rewind(
            &cp(Some(1)),
            RewindMode::Conversation,
            &activity,
            "session",
            || async { Ok(messages(4)) },
            || async { panic!("conversation mode must not restore") },
            |messages| async move {
                assert_eq!(messages.len(), 1);
                Ok(())
            },
            || async { Ok(1) },
        )
        .await
        .unwrap();
        assert_eq!(conversation.restored_files, 0);
        assert_eq!(conversation.messages_after, 1);
    }

    #[tokio::test]
    async fn both_reports_partial_completion_when_transcript_persistence_fails() {
        let activity = Arc::new(crate::commands::chat::RunningAgentSessions::default());
        let err = execute_rewind(
            &cp(Some(1)),
            RewindMode::Both,
            &activity,
            "session",
            || async { Ok(messages(4)) },
            || async { Ok(1) },
            |_| async { Err("disk full".into()) },
            || async { panic!("must not report success after persistence failure") },
        )
        .await
        .unwrap_err();
        assert!(err.contains("文件已恢复"), "{err}");
        assert!(err.contains("disk full"), "{err}");
    }

    #[tokio::test]
    async fn conversation_reload_after_reservation_preserves_messages_past_boundary() {
        let dir = std::env::temp_dir().join(format!("neocoder-rewind-{}", uuid::Uuid::new_v4()));
        let storage = crate::memory::MemoryManager::new(dir.clone());
        let manager = &storage;
        manager.replace_messages("session", &messages(1)).unwrap();
        // Simulate a worker completing after an earlier preflight read but
        // before the rewind reservation. The stale boundary exceeds this
        // transcript, so every newly completed message must survive.
        manager.replace_messages("session", &messages(2)).unwrap();
        let activity = Arc::new(crate::commands::chat::RunningAgentSessions::default());

        let report = execute_rewind(
            &cp(Some(10)),
            RewindMode::Conversation,
            &activity,
            "session",
            || {
                assert!(
                    activity.begin_run("session").is_err(),
                    "the transcript snapshot must be loaded while reserved"
                );
                async move { manager.load_all_messages("session") }
            },
            || async { panic!("conversation mode must not restore") },
            |messages| async move {
                assert_eq!(messages.len(), 2);
                assert!(matches!(messages[1].role, Role::Assistant));
                manager.replace_messages("session", &messages)
            },
            || async move { Ok(manager.load_all_messages("session")?.len()) },
        )
        .await
        .unwrap();

        assert_eq!(report.messages_after, 2);
        let persisted = manager.load_all_messages("session").unwrap();
        assert_eq!(persisted.len(), 2);
        assert!(matches!(persisted[1].role, Role::Assistant));
        drop(activity.begin_run("session").unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
