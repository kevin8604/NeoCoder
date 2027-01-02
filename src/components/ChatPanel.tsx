import AutonomyPanel, { projectMemory } from "./AutonomyPanel";
import type { Autonomy } from "../hooks/useTauri";
import { createChatEvents, historyOffset, historyPage } from "./sessionRuntime";
import { contributions, teamPrompt } from "./workspacePacks";
import { queue } from "./queueStore";
import { inFlight, pendingJob, waitReason, type Payload } from "./taskQueue";
import type { ThreadProps, TaskState } from "./TaskWorkspace";
import ReviewPanel, { type FileChange } from "./ReviewPanel";
import { ListChecks, GitBranch, GitFork, Pencil, RefreshCw, ArrowUp, Paperclip, FileDiff, Bug, FlaskConical, BookOpen, FolderOpen, SquarePen, ChevronDown } from "lucide-react";
import { createContext, useContext, useState, useRef, useEffect, useCallback, Fragment } from "react";
import ReactMarkdown from "react-markdown";
import SyntaxHighlighterWrapper from "./SyntaxHighlighterWrapper";
import type { Components } from "react-markdown";
import MentionMenu, { type MentionItem } from "./MentionMenu";
import {
  sendChatMessage,
  writeFile,
  readFile,
  answerAgentQuestion,
  answerConfirm,
  approvePlan,
  rejectPlan,
  skipPlan,
  getAgents,
  getSessions,
  getSessionMessages,
  forkSession,
  listenToEvent,
  getFileTree,
  flattenFileTree,
  listSkills,
  executeSkill,
  getLspSymbols,
  getSettings,
  modelContextWindow,
  listBuiltinCommands,
  formatBuiltinHelp,
  getModelPrice,
  getContextWindow,
  renameSessionTitle,
  exportSessionTranscript,
  compactSessionNow,
  setSessionModel,
  setSessionEffort as saveEffort,
  getSessionOverrides,
  appendQuickMemory,
  clearSessionMessages,
  type UnlistenFn,
  type LSPSymbol,
  type AgentDefinition,
  type FlatFileItem,
  type SkillDefinition,
  type BuiltinCommand,
  type ModelPrice,
} from "../hooks/useTauri";
import {
  emptyUsage,
  addModelCall,
  CommandOutputView,
  type UsageTotals,
  type CommandOutput,
} from "./CommandOutputCard";
import { ChevronRight, Brain, ClipboardList, HelpCircle, X, AlertTriangle, Check, CheckCircle2, Clock, XCircle, Circle, FileText, Copy, Play, Pause, Sparkles } from "lucide-react";

// ── Image attachment helpers ────────────────────────────────────────

const MAX_IMAGE_SIZE = 10 * 1024 * 1024; // 10MB

/// Group labels for the built-in command menu; mirrors agent::slash::CommandGroup::title.
const COMMAND_GROUP_LABEL: Record<BuiltinCommand["group"], string> = {
  help: "帮助",
  context: "上下文",
  metrics: "度量",
  session: "会话",
  model: "模型",
};

// ── Symbol mention helpers ────────────────────────────────────────────

/// Map a file path to the LSP language key used by the backend `get_symbols`.
function inferLanguage(filePath: string): string {
  const ext = filePath.split(".").pop()?.toLowerCase() ?? "";
  switch (ext) {
    case "rs":
      return "rust";
    case "ts":
    case "tsx":
      return "typescript";
    case "js":
    case "jsx":
      return "javascript";
    case "py":
      return "python";
    case "go":
      return "go";
    case "java":
      return "java";
    case "rb":
      return "ruby";
    case "php":
      return "php";
    case "c":
    case "h":
      return "c";
    case "cpp":
    case "cc":
    case "hpp":
      return "cpp";
    default:
      return "plaintext";
  }
}

function readFileAsBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as string);
    reader.onerror = reject;
    reader.readAsDataURL(file);
  });
}

interface Message {
  role: "user" | "assistant" | "tool" | "thinking" | "system";
  content: string;
  /// Set on `system` messages produced by a built-in slash command.
  command?: CommandOutput;
  toolCalls?: Array<{
    id: string;
    tool_name: string;
    arguments: Record<string, any>;
  }>;
  toolResult?: string;
  toolName?: string;
  isRunning?: boolean;
  durationMs?: number;
  timestamp?: number;
  isRetry?: boolean;
  retryAttempt?: number;
}

/// One row of the merged `/` menu: a built-in command or a user skill.
interface SlashMenuItem {
  key: string;
  trigger: string;
  label: string;
  hint: string;
  tag: string;
  skill?: SkillDefinition;
  command?: BuiltinCommand;
}

interface ToolCallPayload {
  tool_call?: {
    id: string;
    tool_name: string;
    arguments: Record<string, any>;
  };
  ToolCall?: {
    session_id: string;
    tool_call: {
      id: string;
      tool_name: string;
      arguments: Record<string, any>;
      timestamp?: number;
    };
  };
  ToolResult?: {
    session_id: string;
    result: string;
    duration_ms?: number;
  };
  ToolRetry?: {
    session_id: string;
    tool_name: string;
    attempt: number;
    error: string;
  };
  AgentThinking?: {
    session_id: string;
    thought: string;
  };
  AgentLog?: {
    session_id: string;
    level: string;
    message: string;
  };
  ContextTrimmed?: {
    session_id: string;
    trimmed_count: number;
    total_before: number;
    total_after: number;
  };
  ModelCall?: {
    session_id: string;
    agent_id?: string | null;
    iteration: number;
    duration_ms: number;
    prompt_tokens: number;
    completion_tokens: number;
    cached_tokens: number;
    prompt_chars: number;
    prompt_sections: Array<{ title: string; chars: number }>;
  };
  ConfirmResolved?: {session_id:string;confirm_id:string};
  ConfirmRequest?: {
    session_id: string;
    confirm_id: string;
    tool_name: string;
    description: string;
  };
  result?: string;
  tool_result?: string;
  session_id?: string;
  token?: string;
  full_text?: string;
  [key: string]: any;
}

interface TodoItem {
  id: string;
  content: string;
  status: string;
}

interface QuestionOption {
  label: string;
  description: string;
}

interface QuestionItem {
  header: string;
  question: string;
  options: QuestionOption[];
}

interface AskQuestionPayload {
  AskUserQuestion?: {
    session_id: string;
    question_id: string;
    questions: QuestionItem[];
  };
  TodoUpdate?: {
    session_id: string;
    todos: TodoItem[];
  };
  EditDiff?: {
    session_id: string;
    changes: FileChange[];
  };
  [key: string]: any;
}

interface AgentProgress {
  iteration: number;
  totalIterations: number;
  estimatedTokens: number;
  elapsedMs: number;
  status: string;
}

interface LogEntry {
  level: string;
  message: string;
  timestamp: number;
}

// ── Thinking Bubble (collapsible) ─────────────────────────────────────────

function ThinkingBubble({ content }: { content: string }) {
  const [expanded, setExpanded] = useState(false);

  return (
    <div className="thinking-bubble">
      <div
        className="thinking-bubble-header"
        onClick={() => setExpanded(!expanded)}
        style={{ cursor: "pointer", display: "flex", alignItems: "center", gap: 6, userSelect: "none" }}
      >
        <span style={{ transform: expanded ? "rotate(90deg)" : "rotate(0deg)", transition: "transform 0.15s", display: "inline-flex" }}>
          <ChevronRight size={12} />
        </span>
        <Sparkles size={13} />
        <span>Reasoning</span>
        <span style={{ fontSize: 11, color: "var(--text-muted)", marginLeft: "auto" }}>
          {content.length} chars
        </span>
      </div>
      {expanded && (
        <div
          className="thinking-bubble-content"
          style={{
            maxHeight: 400,
            overflow: "auto",
            fontSize: 12,
            lineHeight: 1.5,
            whiteSpace: "pre-wrap",
            wordBreak: "break-word",
          }}
        >
          {content}
        </div>
      )}
    </div>
  );
}

function TodoListCard({ todos }: { todos: TodoItem[] }) {
  const total = todos.length;
  const complete = todos.filter((t) => t.status === "complete").length;
  const inProgress = todos.filter((t) => t.status === "in_progress").length;
  const pending = todos.filter((t) => t.status === "pending").length;
  const cancelled = todos.filter((t) => t.status === "cancelled").length;

  const statusIcon = (s: string) =>
    s === "complete" ? <CheckCircle2 size={12} color="var(--success)" />
    : s === "in_progress" ? <Clock size={12} color="var(--warning)" />
    : s === "cancelled" ? <XCircle size={12} color="var(--error)" />
    : <Circle size={12} color="var(--text-muted)" />;

  return (
    <div className="todo-list-card">
      <div className="todo-list-header">
        <span className="todo-list-title"><ClipboardList size={13} /> Task List</span>
        <span className="todo-list-summary">
          {complete}/{total} done · {inProgress} active · {pending} pending
          {cancelled > 0 && ` · ${cancelled} cancelled`}
        </span>
      </div>
      {total > 0 && (
        <div className="todo-progress-bar">
          <div className="todo-progress-fill" style={{ width: `${total > 0 ? ((complete + cancelled) / total) * 100 : 0}%` }} />
        </div>
      )}
      <div className="todo-list-items">
        {todos.map((t) => (
          <div key={t.id} className={`todo-item status-${t.status}`}>
            <span className="todo-item-icon">{statusIcon(t.status)}</span>
            <span className="todo-item-content">{t.content}</span>
            <span className="todo-item-status">{t.status.replace("_", " ")}</span>
          </div>
        ))}
      </div>
    </div>
  );
}

function AskQuestionDialog({
  payload,
  onAnswer,
  onDismiss,
}: {
  payload: NonNullable<AskQuestionPayload["AskUserQuestion"]>;
  onAnswer: (answers: string[]) => void;
  onDismiss: () => void;
}) {
  const [answers, setAnswers] = useState<Record<number, string>>({});

  function handleSubmit() {
    const result = payload.questions.map((_, i) => answers[i] || "");
    onAnswer(result);
  }

  return (
    <div className="ask-question-overlay" onClick={onDismiss}>
      <div className="ask-question-dialog" onClick={(e) => e.stopPropagation()}>
        <div className="ask-question-header">
          <h3><HelpCircle size={15} /> Agent needs your input</h3>
          <button className="ask-question-close" onClick={onDismiss}><X size={14} /></button>
        </div>
        <div className="ask-question-body">
          {payload.questions.map((q, i) => (
            <div key={i} className="ask-question-item">
              <div className="ask-question-label">{q.header || `Question ${i + 1}`}</div>
              <div className="ask-question-text">{q.question}</div>
              {q.options && q.options.length > 0 ? (
                <div className="ask-question-options">
                  {q.options.map((opt, j) => (
                    <label key={j} className={`ask-question-option ${answers[i] === opt.label ? "selected" : ""}`}>
                      <input
                        type="radio"
                        name={`q-${i}`}
                        value={opt.label}
                        checked={answers[i] === opt.label}
                        onChange={() => setAnswers((prev) => ({ ...prev, [i]: opt.label }))}
                      />
                      <span className="ask-option-label">{opt.label}</span>
                      <span className="ask-option-desc">{opt.description}</span>
                    </label>
                  ))}
                </div>
              ) : (
                <textarea
                  className="ask-question-input"
                  rows={2}
                  placeholder="Type your answer..."
                  value={answers[i] || ""}
                  onChange={(e) => setAnswers((prev) => ({ ...prev, [i]: e.target.value }))}
                />
              )}
            </div>
          ))}
        </div>
        <div className="ask-question-footer">
          <button className="ask-question-cancel" onClick={onDismiss}>Cancel</button>
          <button className="ask-question-submit" onClick={handleSubmit}>Submit</button>
        </div>
      </div>
    </div>
  );
}

function ConfirmDangerDialog({
  payload,
  onAllow,
  onDeny,
}: {
  payload: NonNullable<ToolCallPayload["ConfirmRequest"]>;
  onAllow: () => void;
  onDeny: () => void;
}) {
  return (
    <div className="ask-question-overlay" onClick={onDeny}>
      <div className="ask-question-dialog confirm-danger-dialog" onClick={(e) => e.stopPropagation()}>
        <div className="ask-question-header">
          <h3><AlertTriangle size={15} /> Dangerous Operation</h3>
        </div>
        <div className="ask-question-body">
          <div className="confirm-danger-desc">
            <div className="confirm-danger-tool">{payload.tool_name}</div>
            <div className="confirm-danger-detail">{payload.description}</div>
          </div>
          <p className="confirm-danger-warning">This action may be irreversible. Do you want to proceed?</p>
        </div>
        <div className="ask-question-footer">
          <button className="ask-question-cancel" onClick={onDeny}>Deny</button>
          <button className="confirm-danger-allow" onClick={onAllow}>Allow</button>
        </div>
      </div>
    </div>
  );
}

function CopyButton({ code }: { code: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      className="code-copy-btn"
      onClick={() => {
        navigator.clipboard.writeText(code);
        setCopied(true);
        setTimeout(() => setCopied(false), 2000);
      }}
    >
      {copied ? <><Check size={12} /> Copied</> : <><Copy size={12} /> Copy</>}
    </button>
  );
}

// ── Plan Mode Types ──────────────────────────────────────────────────

interface PlanStep {
  order: number;
  description: string;
  file_path?: string;
  tool_hint?: string;
}

interface PlanCardPayload {
  plan: {
    session_id: string;
    agent_id?: string;
    plan_summary: string;
    plan_steps: PlanStep[];
    affected_files: string[];
  };
}

// ── PlanCard (approval card shown during Planning phase) ────────────

function PlanCard({
  payload,
  onApprove,
  onReject,
  onSkip,
  disabled,
}: {
  payload: PlanCardPayload;
  onApprove: (editedSteps?: PlanStep[]) => void;
  onReject: (reason: string) => void;
  onSkip: () => void;
  disabled: boolean;
}) {
  const [rejectReason, setRejectReason] = useState("");
  const [showRejectInput, setShowRejectInput] = useState(false);
  const [editing, setEditing] = useState(false);
  const [draftSteps, setDraftSteps] = useState<PlanStep[]>(payload.plan.plan_steps);

  const plan = payload.plan;
  const sessionId = plan.session_id;

  const dirty =
    draftSteps.length !== plan.plan_steps.length ||
    draftSteps.some((s, i) => {
      const orig = plan.plan_steps[i];
      return (
        !orig ||
        s.description !== orig.description ||
        s.file_path !== orig.file_path ||
        s.tool_hint !== orig.tool_hint
      );
    });

  function handleApprove() {
    if (editing && dirty) {
      const reordered = draftSteps.map((s, i) => ({ ...s, order: i + 1 }));
      onApprove(reordered);
    } else {
      onApprove();
    }
  }

  function handleReject() {
    if (showRejectInput) {
      onReject(rejectReason);
      setShowRejectInput(false);
      setRejectReason("");
    } else {
      setShowRejectInput(true);
    }
  }

  function handleSkip() {
    onSkip();
  }

  function updateStep(idx: number, patch: Partial<PlanStep>) {
    setDraftSteps((prev) => prev.map((s, i) => (i === idx ? { ...s, ...patch } : s)));
  }

  function removeStep(idx: number) {
    setDraftSteps((prev) => prev.filter((_, i) => i !== idx));
  }

  function addStep() {
    setDraftSteps((prev) => [
      ...prev,
      { order: prev.length + 1, description: "", file_path: "", tool_hint: "" },
    ]);
  }

  function moveStep(idx: number, delta: number) {
    setDraftSteps((prev) => {
      const next = [...prev];
      const target = idx + delta;
      if (target < 0 || target >= next.length) return prev;
      [next[idx], next[target]] = [next[target], next[idx]];
      return next.map((s, i) => ({ ...s, order: i + 1 }));
    });
  }

  return (
    <div className="plan-card">
      <div className="plan-card-header">
        <span className="plan-card-icon"><ClipboardList size={15} /></span>
        <span className="plan-card-title">Execution Plan</span>
        <span className="plan-card-session">#{sessionId.substring(0, 8)}</span>
        <button
          className={`plan-edit-toggle ${editing ? "active" : ""}`}
          onClick={() => setEditing((v) => !v)}
          title={editing ? "Finish editing" : "Edit plan steps"}
        >
          {editing ? "✓ Done" : "✎ Edit"}
        </button>
      </div>

      <div className="plan-card-body">
        {plan.plan_summary && !editing && (
          <div className="plan-card-summary">
            <div className="plan-card-section-title">Summary</div>
            <p>{plan.plan_summary}</p>
          </div>
        )}

        {editing ? (
          <div className="plan-edit-list">
            <div className="plan-card-section-title">
              Steps ({draftSteps.length})
              <button className="plan-step-add" onClick={addStep} title="Add step">+ Add</button>
            </div>
            {draftSteps.map((step, i) => (
              <div key={i} className="plan-step-edit-row">
                <div className="plan-step-edit-order">{i + 1}.</div>
                <div className="plan-step-edit-fields">
                  <textarea
                    className="plan-step-edit-desc"
                    rows={2}
                    value={step.description}
                    placeholder="Step description"
                    onChange={(e) => updateStep(i, { description: e.target.value })}
                  />
                  <div className="plan-step-edit-meta">
                    <input
                      className="plan-step-edit-file"
                      placeholder="file path (optional)"
                      value={step.file_path ?? ""}
                      onChange={(e) => updateStep(i, { file_path: e.target.value })}
                    />
                    <input
                      className="plan-step-edit-tool"
                      placeholder="tool hint (optional)"
                      value={step.tool_hint ?? ""}
                      onChange={(e) => updateStep(i, { tool_hint: e.target.value })}
                    />
                  </div>
                </div>
                <div className="plan-step-edit-actions">
                  <button onClick={() => moveStep(i, -1)} disabled={i === 0} title="Move up">↑</button>
                  <button
                    onClick={() => moveStep(i, 1)}
                    disabled={i === draftSteps.length - 1}
                    title="Move down"
                  >
                    ↓
                  </button>
                  <button
                    className="plan-step-remove"
                    onClick={() => removeStep(i)}
                    title="Remove step"
                  >
                    ✕
                  </button>
                </div>
              </div>
            ))}
          </div>
        ) : (
          plan.plan_steps.length > 0 && (
            <div className="plan-card-steps">
              <div className="plan-card-section-title">
                Steps ({plan.plan_steps.length})
              </div>
              <ol className="plan-step-list">
                {plan.plan_steps.map((step, i) => (
                  <li key={i} className="plan-step-item">
                    <span className="plan-step-order">{step.order}</span>
                    <span className="plan-step-desc">{step.description}</span>
                    {step.file_path && (
                      <span className="plan-step-file"><FileText size={12} /> {step.file_path}</span>
                    )}
                  </li>
                ))}
              </ol>
            </div>
          )
        )}

        {plan.affected_files.length > 0 && !editing && (
          <div className="plan-card-files">
            <div className="plan-card-section-title">
              Affected Files ({plan.affected_files.length})
            </div>
            <div className="plan-file-chips">
              {plan.affected_files.map((f, i) => (
                <span key={i} className="plan-file-chip">{f}</span>
              ))}
            </div>
          </div>
        )}
      </div>

      <div className="plan-card-actions">
        {showRejectInput && (
          <div className="plan-reject-input-area">
            <input
              type="text"
              className="plan-reject-input"
              placeholder="Reason for rejection (optional)..."
              value={rejectReason}
              onChange={(e) => setRejectReason(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") handleReject();
                if (e.key === "Escape") {
                  setShowRejectInput(false);
                  setRejectReason("");
                }
              }}
              autoFocus
              disabled={disabled}
            />
          </div>
        )}
        <div className="plan-card-buttons">
          <button
            className="plan-btn plan-btn-approve"
            onClick={handleApprove}
            disabled={disabled || (editing && draftSteps.length === 0)}
          >
            <Check size={14} /> {editing && dirty ? "Approve (edited)" : "Approve"}
          </button>
          <button
            className="plan-btn plan-btn-reject"
            onClick={handleReject}
            disabled={disabled}
          >
            {showRejectInput ? "✗ Confirm Reject" : "✗ Reject"}
          </button>
          <button
            className="plan-btn plan-btn-skip"
            onClick={handleSkip}
            disabled={disabled}
          >
            ⏭ Skip
          </button>
        </div>
      </div>
    </div>
  );
}

function AgentProgressBar({ progress }: { progress: AgentProgress | null }) {
  if (!progress) return null;
  const pct = progress.totalIterations > 0
    ? Math.round((progress.iteration / progress.totalIterations) * 100)
    : 0;
  const elapsedStr = progress.elapsedMs >= 60000
    ? `${(progress.elapsedMs / 60000).toFixed(1)}m`
    : `${Math.round(progress.elapsedMs / 1000)}s`;
  return (
    <div className="agent-progress-bar">
      <div className="agent-progress-header">
        <span className="agent-progress-status">{progress.status}</span>
        <span className="agent-progress-metrics">
          Step {progress.iteration + 1}/{progress.totalIterations}
          {progress.estimatedTokens > 0 && ` · ~${progress.estimatedTokens} tokens`}
          {progress.elapsedMs > 0 && ` · ${elapsedStr}`}
        </span>
      </div>
      <div className="agent-progress-track">
        <div className="agent-progress-fill" style={{ width: `${Math.min(pct, 100)}%` }} />
      </div>
    </div>
  );
}

function ExecutionReport({ logs }: { logs: LogEntry[] }) {
  const entries = logs.filter(entry =>
    /^(上下文|上下文压缩|协作|规划|验收|待验证|正在验证|自动修复|错误定位) · | · exit -?\d+$/.test(entry.message));
  if (!entries.length) return null;
  const last = entries[entries.length - 1].message;
  return <details className="execution-report">
    <summary>自主任务 · {last.split("\n")[0].slice(0, 90)}</summary>
    {entries.map((entry, i) => <div key={i} className={entry.level}>
      <time>{new Date(entry.timestamp).toLocaleTimeString()}</time>
      <span>{entry.message}</span>
    </div>)}
  </details>;
}

function LogPanel({ logs, open, onToggle }: { logs: LogEntry[]; open: boolean; onToggle: () => void }) {
  return (
    <div className={`agent-log-panel ${open ? "open" : ""}`}>
      <div className="agent-log-header" onClick={onToggle}>
        <span>{open ? "▼" : "▶"} Agent Log ({logs.length === 500 ? "最近 500 条" : logs.length})</span>
      </div>
      {open && (
        <div className="agent-log-body">
          {logs.length === 0 && <div className="agent-log-empty">No log entries yet</div>}
          {logs.map((entry, i) => (
            <div key={i} className={`agent-log-entry level-${entry.level}`}>
              <span className="agent-log-level">[{entry.level}]</span>
              <span className="agent-log-msg">{entry.message}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

function ToolCard({ toolName, arguments: args, result, isRunning, durationMs, isRetry }: {
  toolName: string;
  arguments?: Record<string, any>;
  result?: string;
  isRunning?: boolean;
  durationMs?: number;
  isRetry?: boolean;
}) {
  const [collapsed, setCollapsed] = useState(true);

  const toolIcon = toolName === "read_file" ? "📖"
    : toolName === "write_file" ? "✏️"
    : toolName === "append_file" ? "➕"
    : toolName === "delete_file" ? "🗑️"
    : toolName === "list_directory" ? "📂"
    : toolName === "create_directory" ? "📁"
    : toolName === "delete_directory" ? "🔥"
    : toolName === "get_symbols" ? "🔍"
    : "🔧";

  const durationStr = durationMs !== undefined && durationMs > 0
    ? durationMs >= 1000
      ? `${(durationMs / 1000).toFixed(1)}s`
      : `${durationMs}ms`
    : null;

  return (
    <div className={`tool-card ${isRunning ? "running" : "done"} ${isRetry ? "retry" : ""}`}>
      <div className="tool-card-header">
        <span className="tool-card-icon">{isRunning ? "⏳" : isRetry ? "⚠️" : "✓"}</span>
        <span className="tool-card-name">{toolIcon} {toolName}</span>
        {durationStr && <span className="tool-card-duration">{durationStr}</span>}
        {isRunning && <span className="tool-card-spinner" />}
      </div>
      {isRetry && <div className="tool-card-retry-badge">Auto-retry after failure</div>}
      {args && Object.keys(args).length > 0 && (
        <div className="tool-card-args">
          {Object.entries(args).slice(0, 3).map(([key, val]) => (
            <span key={key} className="tool-card-arg">
              <span className="tool-card-arg-key">{key}:</span>
              <span className="tool-card-arg-val">{String(val).substring(0, 80)}</span>
            </span>
          ))}
        </div>
      )}
      {result !== undefined && (
        <div className="tool-card-result">
          <button
            className="tool-card-toggle"
            onClick={() => setCollapsed(!collapsed)}
          >
            {collapsed ? "▶" : "▼"} Result
          </button>
          {!collapsed && (
            <pre className="tool-card-result-content">
              <code>{result.substring(0, 2000)}{result.length > 2000 ? "..." : ""}</code>
            </pre>
          )}
        </div>
      )}
    </div>
  );
}

// ── Edit Code Block with Diff Preview ──────────────────────────────────────

const EditRoot = createContext("");
function normalizeEditPath(value: string) {
  return value.replace(/\\/g, "/").replace(/^\/\/\?\/UNC\//i, "//").replace(/^\/\/\?\//, "");
}
function EditCodeBlock({ fileLang, filePath: proposed, codeString }: { fileLang: string; filePath: string; codeString: string }) {
  const root = normalizeEditPath(useContext(EditRoot)).replace(/\/$/, "");
  const name = normalizeEditPath(proposed);
  const absolute = /^(?:[A-Za-z]:|\/)/.test(name);
  const filePath = root && !absolute ? root + "/" + name : name;
  const outside = !!root && (name.split("/").includes("..") || !filePath.startsWith(root + "/"));
  const [diffState, setDiffState] = useState<"idle" | "loading" | "reviewing" | "applied" | "error">("idle");
  const [originalContent, setOriginalContent] = useState("");

  const handleApplyClick = async () => {
    if (outside) { setDiffState("error"); return; }
    try {
      setDiffState("loading");
      const current = await readFile(filePath);
      if (current === null) {
        // File doesn't exist — write directly (new file)
        const success = await writeFile(filePath, codeString);
        if (!success) throw new Error("Write file failed");
        setDiffState("applied");
        setTimeout(() => setDiffState("idle"), 2000);
        return;
      }
      // Show diff preview
      setOriginalContent(current);
      setDiffState("reviewing");
    } catch (err) {
      console.error("Failed to read file for diff:", err);
      setDiffState("error");
      setTimeout(() => setDiffState("idle"), 2000);
    }
  };

  const handleAccept = async () => {
    if (outside) { setDiffState("error"); return; }
    try {
      const success = await writeFile(filePath, codeString);
      if (!success) throw new Error("Write file failed");
      setDiffState("applied");
      setTimeout(() => setDiffState("idle"), 2000);
    } catch (err) {
      console.error("Failed to apply edit:", err);
      setDiffState("error");
      setTimeout(() => setDiffState("idle"), 2000);
    }
  };

  const handleReject = () => {
    setDiffState("idle");
  };

  // Compute simple line-level diff for review
  const computeDiff = () => {
    const oldLines = originalContent.split("\n");
    const newLines = codeString.split("\n");
    const maxLen = Math.max(oldLines.length, newLines.length);
    const diffs: { type: "same" | "removed" | "added" | "changed"; oldLine?: string; newLine?: string; lineNum: number }[] = [];
    for (let i = 0; i < maxLen; i++) {
      const ol = oldLines[i];
      const nl = newLines[i];
      if (ol === nl) {
        diffs.push({ type: "same", oldLine: ol, newLine: nl, lineNum: i + 1 });
      } else if (ol === undefined) {
        diffs.push({ type: "added", newLine: nl, lineNum: i + 1 });
      } else if (nl === undefined) {
        diffs.push({ type: "removed", oldLine: ol, lineNum: i + 1 });
      } else {
        diffs.push({ type: "changed", oldLine: ol, newLine: nl, lineNum: i + 1 });
      }
    }
    return diffs;
  };

  const btnLabel = diffState === "loading" ? "..." : diffState === "applied" ? "✓ Applied" : diffState === "error" ? "Failed" : "Apply";
  const btnClass = `edit-apply-btn${diffState === "applied" ? " applied" : diffState === "error" ? " error" : ""}`;

  return (
    <div className="code-block-wrapper edit-code-block">
      <div className="edit-code-block-header">
        <span className="code-lang">{fileLang}</span>
        <span className="edit-file-path">{filePath}</span>
        {diffState !== "reviewing" && (
          <button className={btnClass} onClick={handleApplyClick} disabled={diffState === "loading"}>
            {btnLabel}
          </button>
        )}
        {diffState === "reviewing" && (
          <>
            <button className="edit-apply-btn" style={{ background: "var(--success, #a6e3a1)", color: "#1e1e2e" }} onClick={handleAccept}>
              ✓ Accept
            </button>
            <button className="edit-apply-btn" style={{ background: "var(--error, #f38ba8)", color: "#1e1e2e" }} onClick={handleReject}>
              ✕ Reject
            </button>
          </>
        )}
      </div>

      {diffState === "reviewing" ? (
        <div className="edit-diff-view" style={{ maxHeight: 400, overflow: "auto", fontFamily: "monospace", fontSize: 12, lineHeight: 1.6 }}>
          {computeDiff().map((d, i) => {
            if (d.type === "same") {
              return (
                <div key={i} style={{ display: "flex", background: "transparent", borderBottom: "1px solid var(--border-subtle, #21212e)" }}>
                  <span style={{ width: 36, textAlign: "right", padding: "1px 6px", color: "var(--text-muted, #6c7086)", userSelect: "none", flexShrink: 0, fontSize: 11 }}>{d.lineNum}</span>
                  <pre style={{ flex: 1, margin: 0, padding: "1px 8px", color: "var(--text-muted, #6c7086)", whiteSpace: "pre-wrap", wordBreak: "break-word" }}>{d.newLine || " "}</pre>
                </div>
              );
            }
            if (d.type === "changed") {
              return (
                <Fragment key={i}>
                  <div style={{ display: "flex", background: "rgba(243, 139, 168, 0.12)", borderBottom: "1px solid var(--border-subtle, #21212e)" }}>
                    <span style={{ width: 36, textAlign: "right", padding: "1px 6px", color: "var(--error, #f38ba8)", userSelect: "none", flexShrink: 0, fontSize: 11 }}>{d.lineNum}</span>
                    <pre style={{ flex: 1, margin: 0, padding: "1px 8px", color: "var(--error, #f38ba8)", whiteSpace: "pre-wrap", wordBreak: "break-word" }}>- {d.oldLine}</pre>
                  </div>
                  <div style={{ display: "flex", background: "rgba(166, 227, 161, 0.12)", borderBottom: "1px solid var(--border-subtle, #21212e)" }}>
                    <span style={{ width: 36, textAlign: "right", padding: "1px 6px", color: "var(--success, #a6e3a1)", userSelect: "none", flexShrink: 0, fontSize: 11 }}>+</span>
                    <pre style={{ flex: 1, margin: 0, padding: "1px 8px", color: "var(--success, #a6e3a1)", whiteSpace: "pre-wrap", wordBreak: "break-word" }}>{d.newLine}</pre>
                  </div>
                </Fragment>
              );
            }
            if (d.type === "removed") {
              return (
                <div key={i} style={{ display: "flex", background: "rgba(243, 139, 168, 0.12)", borderBottom: "1px solid var(--border-subtle, #21212e)" }}>
                  <span style={{ width: 36, textAlign: "right", padding: "1px 6px", color: "var(--error, #f38ba8)", userSelect: "none", flexShrink: 0, fontSize: 11 }}>{d.lineNum}</span>
                  <pre style={{ flex: 1, margin: 0, padding: "1px 8px", color: "var(--error, #f38ba8)", whiteSpace: "pre-wrap", wordBreak: "break-word" }}>- {d.oldLine}</pre>
                </div>
              );
            }
            // added
            return (
              <div key={i} style={{ display: "flex", background: "rgba(166, 227, 161, 0.12)", borderBottom: "1px solid var(--border-subtle, #21212e)" }}>
                <span style={{ width: 36, textAlign: "right", padding: "1px 6px", color: "var(--success, #a6e3a1)", userSelect: "none", flexShrink: 0, fontSize: 11 }}>+</span>
                <pre style={{ flex: 1, margin: 0, padding: "1px 8px", color: "var(--success, #a6e3a1)", whiteSpace: "pre-wrap", wordBreak: "break-word" }}>{d.newLine}</pre>
              </div>
            );
          })}
        </div>
      ) : (
        <SyntaxHighlighterWrapper language={fileLang} code={codeString} />
      )}
    </div>
  );
}

const markdownComponents: Components = {
  code({ className, children, ...props }) {
    const match = /language-(\w+):(.+)/.exec(className || "");
    const codeString = String(children).replace(/\n$/, "");

    // Edit mode: code block with file path (```language:path/to/file)
    if (match) {
      const fileLang = match[1];
      const filePath = match[2].trim();
      return <EditCodeBlock fileLang={fileLang} filePath={filePath} codeString={codeString} />;
    }

    const langMatch = /language-(\w+)/.exec(className || "");
    if (langMatch) {
      return (
        <div className="code-block-wrapper">
          <div className="code-block-header">
            <span className="code-lang">{langMatch[1]}</span>
            <CopyButton code={codeString} />
          </div>
          <SyntaxHighlighterWrapper
            language={langMatch[1]}
            code={codeString}
          />
        </div>
      );
    }

    return (
      <code className="inline-code" {...props}>
        {children}
      </code>
    );
  },
};

const chatEvents = createChatEvents<ToolCallPayload>(fn => listenToEvent("chat-event", fn));

export default function ChatPanel(studio: ThreadProps) {
  const { projectPath, sessionId } = studio;
  const activeId = useRef("");
  const refreshFile = useRef(studio.onRefresh);
  refreshFile.current = studio.onRefresh;
  const [loading, setLoading] = useState(true);
  const [modelMenu, setModelMenu] = useState(false);
  const [levels, setLevels] = useState<string[]>([]);
  const [outcome, setOutcome] = useState<TaskState["status"]>("idle");
  const [stopping, setStopping] = useState(false);
  const [messages, setMessages] = useState<Message[]>([]);
  const [input, setInput] = useState("");
  useEffect(() => {
    function insertPreview(event: Event) {
      const detail = (event as CustomEvent<{session:string;draft:string}>).detail;
      if (detail?.session !== sessionId || !detail.draft) return;
      event.preventDefault();
      setInput(old => old ? old + "\n\n" + detail.draft : detail.draft);
    }
    window.addEventListener("neocoder-preview-draft", insertPreview);
    return () => window.removeEventListener("neocoder-preview-draft", insertPreview);
  }, [sessionId]);
  const [mode, setMode] = useState<"ask" | "edit" | "agent">("ask");
  const [agentId, setAgentId] = useState<string>("orchestrator");
  const [agents, setAgents] = useState<AgentDefinition[]>([]);
  const {job}=studio;
  const streaming=!!job && inFlight(job);
  const queued=!!job && pendingJob(job);
  const [listening,setListening]=useState(false);
  const restored=useRef(job?.id);

  const [todoList, setTodoList] = useState<TodoItem[]>([]);
  const [fileChanges, setFileChanges] = useState<FileChange[]>([]);
  const [questionDialog, setQuestionDialog] = useState<AskQuestionPayload["AskUserQuestion"] | null>(null);
  const [agentProgress, setAgentProgress] = useState<AgentProgress | null>(null);
  const [paused, setPaused] = useState(false);
  const [agentLogs, setAgentLogs] = useState<LogEntry[]>([]);
  const [logPanelOpen, setLogPanelOpen] = useState(false);
  const [thinkingText, setThinkingText] = useState("");
  const [trimNotice, setTrimNotice] = useState<string | null>(null);
  const [confirmDialog, setConfirmDialog] = useState<ToolCallPayload["ConfirmRequest"] | null>(null);
  const [planDialog, setPlanDialog] = useState<PlanCardPayload | null>(null);
  activeId.current = sessionId;
  const storedTitle = studio.storedTitle;
  const title = (storedTitle === "Session" ? "" : storedTitle) || ((job?.repair || job?.context) && job.title) || messages.find(m => m.role === "user")?.content.slice(0, 50) || "";
  const needsInput = !!(questionDialog || planDialog || confirmDialog);
  const status = queued ? job!.phase : streaming ? (needsInput ? "waiting" : paused ? "paused" : "running") : outcome;
  useEffect(() => {
    if (!streaming || queued) {
      setStopping(false);
      setPaused(false);
      setConfirmDialog(null);
      setQuestionDialog(null);
      setPlanDialog(null);
    }
  }, [streaming,queued]);

  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [autonomy, setAutonomy] = useState<Autonomy>();
  const [configureRun, setConfigureRun] = useState(false);
  const memoryRoot = studio.owner || projectPath || "";
  const [planMode, setPlanMode] = useState(false);
  const [budgetExhausted, setBudgetExhausted] = useState<{ summary: string; maxIterations: number } | null>(null);

  const getEffectiveProjectPath = useCallback(() => {
    return projectPath || "";
  }, [projectPath]);

  useEffect(()=>{ if(job?.phase==="cancelled")setBudgetExhausted(null); },[job?.phase]);

  // ── Mention menu state ──
  const [mentionItems, setMentionItems] = useState<MentionItem[]>([]);
  const [mentionIndex, setMentionIndex] = useState(0);
  const [mentionVisible, setMentionVisible] = useState(false);
  const [mentionTriggerPos, setMentionTriggerPos] = useState<{ top: number; left: number }>({ top: 60, left: 0 });
  const [mentionQuery, setMentionQuery] = useState("");
  const [mentionTriggerStart, setMentionTriggerStart] = useState(-1); // position of @ or # in input
  // Guards stale async symbol results (a newer query supersedes older ones)
  const symbolSearchRef = useRef(0);
  const [attachedFiles, setAttachedFiles] = useState<FlatFileItem[]>([]);
  const [attachedImages, setAttachedImages] = useState<string[]>([]);
  const [editingIndex, setEditingIndex] = useState<number | null>(null);
  const [editContent, setEditContent] = useState("");
  const [projectFiles, setProjectFiles] = useState<FlatFileItem[]>([]);
  const [dragOver, setDragOver] = useState(false);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const mentionDebounceRef = useRef<number>(0);
  const messagesEndRef = useRef<HTMLDivElement>(null);

  // ── Slash menu state (built-in commands + user skills share one menu) ──
  const [skills, setSkills] = useState<SkillDefinition[]>([]);
  const [builtinCommands, setBuiltinCommands] = useState<BuiltinCommand[]>([]);
  const [slashMenuVisible, setSlashMenuVisible] = useState(false);
  const [slashMenuIndex, setSlashMenuIndex] = useState(0);
  const [slashMenuItems, setSlashMenuItems] = useState<SlashMenuItem[]>([]);
  const [slashTriggerStart, setSlashTriggerStart] = useState(-1);

  // ── Composer badge: effective model (session override wins) + effort ──
  const [chatModel, setChatModel] = useState("");
  const [sessionModelOverride, setSessionModelOverride] = useState("");
  const [sessionEffort, setSessionEffort] = useState("");
  const [contextWindow, setContextWindow] = useState(0);
  const [modelPrice, setModelPrice] = useState<ModelPrice | null>(null);
  const [usage, setUsage] = useState<UsageTotals>(emptyUsage);
  const [historyStart, setHistoryStart] = useState(0);
  const savedHistory = useRef(new WeakSet<Message[]>());
  // Only discard an unchanged snapshot that can be read back from disk.
  const releasable = savedHistory.current.has(messages) && !job && !loading && !streaming &&
    !input && !attachedFiles.length && !attachedImages.length && editingIndex === null &&
    !autonomy && !planMode && mode === "ask" && agentId === "orchestrator" && !usage.calls && !agentLogs.length && !fileChanges.length &&
    !needsInput && !errorMessage && !budgetExhausted;
  useEffect(() => {
    studio.onState(sessionId, { title, status, releasable, changes: fileChanges.length });
  }, [sessionId, title, status, releasable, fileChanges.length, studio.onState]);
  const effectiveModel = sessionModelOverride || chatModel;
  const schedule = useCallback((continuation:boolean, ...args:Payload) => {
    if (args[2] === "agent" && autonomy && !continuation) {
      if (!memoryRoot || !args[8]) throw Error("请先打开项目");
      args[9] = { ...autonomy, memory: localStorage.getItem(projectMemory(memoryRoot)) || "" };
    }
    setConfigureRun(false);
    queue.enqueue(args, studio.owner, sessionModelOverride, sessionEffort, studio.options, continuation);
    studio.onScheduled(sessionId);
  }, [autonomy, memoryRoot, studio.owner, studio.options, studio.onScheduled, sessionId, sessionModelOverride, sessionEffort]);

  useEffect(()=>{
    if(loading || !listening)return;
    return queue.bind(sessionId,{root:projectPath || "",run:async task=>{
      const args=task.args!;
      if (args[9]) setAgentLogs([]);
      setErrorMessage(null);
      setBudgetExhausted(null);
      setStopping(false);
      if(restored.current===task.id || task.attempts>1) {
        setMode(task.mode as typeof mode);
        if(args[3])setAgentId(args[3]);
        setPlanMode(!!args[5]);
        setAutonomy(args[9]);
        setMessages(prev=>{
          const last=prev[prev.length-1];
          if(last?.role==="user" && last.content===args[1])return prev;
          return [...prev,{role:"user",content:args[1]}];
        });
      }
      restored.current=undefined;
      try {
        if(task.model!==sessionModelOverride) setSessionModelOverride(await setSessionModel(sessionId,task.model || undefined));
        if(task.effort!==sessionEffort) setSessionEffort(await saveEffort(sessionId,task.effort || undefined));
        const request:typeof args=[...args];
        request[1]=teamPrompt(task.project,args[1]);
        if(await sendChatMessage(...request)===null)throw Error("请检查桌面应用及模型连接");
      } catch(e) {
        setOutcome("failed");setErrorMessage(String(e));throw e;
      }
    }});
  },[sessionId,projectPath,loading,listening,sessionModelOverride,sessionEffort]);

  useEffect(()=>{
    if(!job?.args || loading || restored.current!==job.id)return;
    setMode(job.mode as typeof mode);
    if(job.args?.[3])setAgentId(job.args[3]);
    setAutonomy(job.args[9]);
    if(job.phase==="budget")setBudgetExhausted({summary:"上次任务达到执行预算",maxIterations:0});
    if(job.phase==="running" && listening) {
      // A live worker may finish while the WebView is restoring its event listener.
      import("@tauri-apps/api/core").then(({invoke})=>invoke<string[]>("active_task_sessions")).then(ids=>{
        if(ids && !ids.includes(sessionId) && queue.snapshot().jobs.find(j=>j.session===sessionId)?.id===job.id)
          queue.finish(sessionId,"interrupted","未收到完成事件，请检查会话记录");
      }).catch(()=>{});
    }
  },[loading,listening,job?.id]);

  useEffect(() => {
    let alive = true;
    getSettings().then((s) => {
      if (alive && s) setChatModel(s.chat_model);
    });
    return () => {
      alive = false;
    };
  }, [modelMenu]);

  // Window size and pricing come from Rust so `/context` and the agent's
  // compaction threshold can never disagree about the ceiling.
  useEffect(() => {
    if (!effectiveModel) return;
    let alive = true;
    getContextWindow(effectiveModel).then((w) => {
      if (alive) setContextWindow(w);
    });
    getModelPrice(effectiveModel).then((p) => {
      if (alive) setModelPrice(p);
    });
    return () => {
      alive = false;
    };
  }, [effectiveModel]);

  // Usage is per session: switching transcripts starts a fresh accumulator.
  useEffect(() => {
    setUsage(emptyUsage());
  }, [sessionId]);

  useEffect(() => {
    getAgents().then(setAgents);
    listBuiltinCommands().then(setBuiltinCommands).catch(() => {});
  }, []);

  useEffect(() => {
    let current = true;
    setProjectFiles([]);
    if (!studio.selected) return;
    if (projectPath) getFileTree(projectPath).then(tree => {
      if (current) setProjectFiles(flattenFileTree(tree));
    }).catch(() => {});
    listSkills().then(list => { if (current) setSkills(list); }).catch(() => {});
    return () => { current = false; };
  }, [projectPath, studio.selected]);

  useEffect(() => () => {
    if (mentionDebounceRef.current) clearTimeout(mentionDebounceRef.current);
  }, []);

  useEffect(() => {
    if (!studio.visible) return;
    const frame = requestAnimationFrame(() =>
      messagesEndRef.current?.scrollIntoView({ behavior: streaming ? "auto" : "smooth" }));
    return () => cancelAnimationFrame(frame);
  }, [messages, streaming, studio.visible]);

  // Listen for streaming events
  useEffect(() => {
    let unlisten: UnlistenFn | null = null;
    let disposed = false;

    async function setup() {
      unlisten = await chatEvents.subscribe(sessionId, payload => {
        if (disposed) return;
        // ── ToolRetry 事件 ──
        if (payload?.ToolRetry) {
          setMessages((prev) => {
            const updated = [...prev];
            for (let i = updated.length - 1; i >= 0; i--) {
              if (updated[i].role === "tool" && updated[i].toolName === payload.ToolRetry?.tool_name && !updated[i].isRunning) {
                updated[i] = { ...updated[i], isRetry: true, retryAttempt: payload.ToolRetry?.attempt };
                break;
              }
            }
            return updated;
          });
          return;
        }

        // ── AgentThinking 事件 ──
        if (payload?.AgentThinking) {
          const thought = payload.AgentThinking.thought;
          setThinkingText((prev) => prev + thought);
          return;
        }

        // ── AgentLog 事件 ──
        if (payload?.AgentLog) {
          if (payload.AgentLog.message.startsWith("自动修复 · ")) {
            setMessages(previous => {
              const last = previous[previous.length - 1];
              return last?.role === "assistant"
                ? [...previous.slice(0,-1), { ...last, content: "验证未通过，正在修复…" }]
                : previous;
            });
          }
          setAgentLogs((prev) => [...prev.slice(-499), {
            level: payload.AgentLog!.level,
            message: payload.AgentLog!.message,
            timestamp: Date.now(),
          }]);
          return;
        }

        // ── ContextTrimmed 事件 ──
        if (payload?.ContextTrimmed) {
          const ct = payload.ContextTrimmed;
          setTrimNotice(`Context trimmed: ${ct.total_before} → ${ct.total_after} messages (removed ${ct.trimmed_count})`);
          setTimeout(() => setTrimNotice(null), 5000);
          return;
        }

        // ── ModelCall 事件：/context /cost /usage 的唯一数据源 ──
        if (payload?.ModelCall) {
          setUsage((prev) => addModelCall(prev, payload.ModelCall!));
          return;
        }

        // ── ConfirmRequest 事件（危险操作确认） ──
        if (payload?.ConfirmResolved) {
          const id=payload.ConfirmResolved.confirm_id;
          setConfirmDialog(previous=>previous?.confirm_id===id?null:previous);
          return;
        }
        if (payload?.ConfirmRequest) {
          setConfirmDialog(payload.ConfirmRequest);
          return;
        }

        // ── ToolCall 事件 ──
        const toolCallData = payload?.ToolCall?.tool_call || payload?.tool_call;
        if (toolCallData) {
          // Flush accumulated thinking text as a thinking message
          setThinkingText((prev) => {
            if (prev.trim()) {
              setMessages((msgs) => [...msgs, { role: "thinking", content: prev.trim() }]);
            }
            return "";
          });
          setMessages((prev) => [...prev, {
            role: "tool",
            content: "",
            toolName: toolCallData.tool_name,
            toolCalls: [toolCallData],
            isRunning: true,
            timestamp: (toolCallData as any).timestamp || Date.now(),
          }]);
          return;
        }

        // ── ToolResult 事件 ──
        const toolResultStr = payload?.ToolResult?.result ?? payload?.result ?? payload?.tool_result;
        if (toolResultStr !== undefined && toolResultStr !== null) {
          setMessages((prev) => {
            const updated = [...prev];
            for (let i = updated.length - 1; i >= 0; i--) {
              if (updated[i].role === "tool" && updated[i].isRunning) {
                updated[i] = {
                  ...updated[i],
                  toolResult: String(toolResultStr),
                  isRunning: false,
                  durationMs: payload?.ToolResult?.duration_ms || 0,
                };
                break;
              }
            }
            return updated;
          });
          return;
        }

        // ── AgentStatus 事件（带进度信息） ──
        if (payload?.AgentStatus) {
          // Handle both old and new format
          const s = payload.AgentStatus as any;
          setAgentProgress({
            iteration: s.iteration ?? 0,
            totalIterations: s.total_iterations ?? 10,
            estimatedTokens: s.estimated_tokens ?? 0,
            elapsedMs: s.elapsed_ms ?? 0,
            status: s.status ?? "",
          });
          // C1: track paused state from the agent main loop
          setPaused(s.status === "paused");
          return;
        }

        // ── EditDiff 事件 ──
        if (payload?.EditDiff) {
          setFileChanges(payload.EditDiff.changes);
          for (const change of payload.EditDiff.changes) {
            refreshFile.current(change.file_path).catch(err => setErrorMessage(String(err)));
          }
          return;
        }

        // ── TodoUpdate 事件 ──
        if (payload?.TodoUpdate) {
          setTodoList(payload.TodoUpdate.todos);
          return;
        }

        // ── PlanCreated 事件（显示审批卡片） ──
        if (payload?.PlanCreated) {
          setPlanDialog(payload as PlanCardPayload);
          return;
        }

        // ── PlanApproved / PlanRejected 事件（关闭审批卡片） ──
        if (payload?.PlanApproved || payload?.PlanRejected) {
          setPlanDialog(null);
          return;
        }

        // ── AskUserQuestion 事件 ──
        if (payload?.AskUserQuestion) {
          setQuestionDialog(payload.AskUserQuestion);
          return;
        }

        // ── Delta 事件（流式 token） ──
        const deltaToken = payload?.Delta?.token ?? payload?.token;
        if (deltaToken) {
          // Check if this is thinking content (prefixed with [THINKING] by backend)
          if (deltaToken.startsWith("[THINKING]")) {
            const thinkingContent = deltaToken.slice("[THINKING]".length);
            setThinkingText((prev) => prev + thinkingContent);
            return;
          }

          // If we were accumulating thinking text and now get regular text,
          // flush the thinking text as a thinking message first
          setThinkingText((prev) => {
            if (prev.trim()) {
              setMessages((msgs) => [...msgs, { role: "thinking", content: prev.trim() }]);
            }
            return "";
          });

          setMessages((prev) => {
            const last = prev[prev.length - 1];
            if (last?.role === "assistant") {
              const updated = [...prev];
              updated[updated.length - 1] = {
                ...last,
                content: last.content + deltaToken,
              };
              return updated;
            }
            return [...prev, { role: "assistant" as const, content: deltaToken }];
          });
          return;
        }

        // ── Finished 事件 ──
        const finishedPayload = payload?.Finished ?? (payload?.full_text !== undefined ? payload : null);
        if (finishedPayload) {
          queue.finish(sessionId,"done","",finishedPayload.full_text ?? finishedPayload.Finished?.full_text ?? "");
          setOutcome("done");
          const fullText = finishedPayload.full_text ?? finishedPayload.Finished?.full_text ?? "";
          setMessages((prev) => {
            const last = prev[prev.length - 1];
            if (last?.role === "assistant") {
              const updated = [...prev];
              updated[updated.length - 1] = {
                ...last,
                content: fullText || last.content,
              };
              return updated;
            }
            // If no assistant message yet but we got full_text, add one
            if (fullText) {
              return [...prev, { role: "assistant" as const, content: fullText }];
            }
            return prev;
          });
          setAgentProgress(null);
          return;
        }

        // ── BudgetExhausted 事件 ──
        const budgetPayload = payload?.BudgetExhausted;
        if (budgetPayload) {
          queue.finish(sessionId,"budget","达到执行预算，请继续或取消");
          setOutcome("idle");
          const summary = budgetPayload.summary || "";
          const maxIter = budgetPayload.max_iterations || 0;
          setMessages((prev) => {
            const last = prev[prev.length - 1];
            if (last?.role === "assistant") {
              const updated = [...prev];
              updated[updated.length - 1] = {
                ...last,
                content: summary || last.content,
              };
              return updated;
            }
            if (summary) {
              return [...prev, { role: "assistant" as const, content: summary }];
            }
            return prev;
          });
          setAgentProgress(null);
          setBudgetExhausted({ summary, maxIterations: maxIter });
          return;
        }

        // ── Error 事件 ──
        const errorPayload = payload?.Error;
        if (errorPayload) {
          if (errorPayload.message === "Agent cancelled by user" &&
              queue.snapshot().jobs.find(j => j.session === sessionId)?.phase === "cancelled") return;
          setOutcome("failed");
          const errMsg = errorPayload.message || "Unknown error";
          queue.finish(sessionId,"failed",errMsg);
          setMessages((prev) => [
            ...prev,
            { role: "assistant" as const, content: `⚠️ **Error**: ${errMsg}` },
          ]);
          setAgentProgress(null);
          return;
        }

        // ── Cancelled 事件 ──
        if (payload?.Cancelled) {
          queue.finish(sessionId,"cancelled");
          setOutcome("cancelled");
          setMessages((prev) => [
            ...prev,
            { role: "assistant" as const, content: "⏹️ Agent cancelled." },
          ]);
          setAgentProgress(null);
          return;
        }
      });
      if (disposed) unlisten?.();
      else setListening(true);
    }

    setup();
    return () => {
      disposed = true;
      if (unlisten) unlisten();
    };
  }, []);

  // ── Tauri native file-drop event listener ──
  // Listens for files/directories dropped from the OS file explorer,
  // providing real filesystem paths (not browser File objects).
  useEffect(() => {
    if (!studio.visible) return;
    let disposed = false;
    let unlistenDrop: (() => void) | null = null;
    let unlistenHover: (() => void) | null = null;
    let unlistenCancel: (() => void) | null = null;

    async function setup() {
      try {
        const { listen } = await import("@tauri-apps/api/event");

        // File drop: extract real paths and add to attached files
        unlistenDrop = await listen<{ paths: string[] }>(
          "tauri://file-drop",
          (event) => {
            if (disposed) return;
            const paths = event.payload?.paths;
            if (!paths || paths.length === 0) return;

            const newItems: FlatFileItem[] = paths.map((p) => {
              const name = p.split(/[\\/]/).filter(Boolean).pop() || p;
              // Heuristic: no extension + path separator at end → likely a directory
              const isDir = !name.includes(".") || p.endsWith("/") || p.endsWith("\\");
              return { name, path: p, is_dir: isDir };
            });

            setAttachedFiles((prev) => {
              const existing = new Set(prev.map((f) => f.path));
              const unique = newItems.filter((item) => !existing.has(item.path));
              return [...prev, ...unique];
            });
            setDragOver(false);
          }
        );

        // File drop hover: show drag-over visual
        unlistenHover = await listen("tauri://file-drop-hover", () => {
          if (!disposed) setDragOver(true);
        });

        // File drop cancelled: remove drag-over visual
        unlistenCancel = await listen("tauri://file-drop-cancelled", () => {
          if (!disposed) setDragOver(false);
        });
        if (disposed) { unlistenDrop?.(); unlistenHover?.(); unlistenCancel?.(); }
      } catch {
        // Not in Tauri environment — ignore
      }
    }

    setup();
    return () => {
      disposed = true;
      unlistenDrop?.();
      unlistenHover?.();
      unlistenCancel?.();
    };
  }, [studio.visible]);

  // ── Mention menu logic ──
  const SPECIAL_COMMANDS: MentionItem[] = [
    { id: "codebase", label: "codebase", type: "codebase", description: "Search the entire codebase (RAG)" },
  ];

    // Fetch document symbols of the open file matching the current query.
    const loadMentionSymbols = useCallback((matchQuery: string) => {
      const requestId = ++symbolSearchRef.current;
      const editor = (window as any).__neocoder_editor;
      const filePath = editor?.getFilePath?.();
      if (!filePath || !matchQuery) return;
  
      getLspSymbols(inferLanguage(filePath), filePath)
        .then((symbols) => {
          // Drop stale results (a newer query or a closed menu superseded us)
          if (symbolSearchRef.current !== requestId) return;
          const filtered = symbols
            .filter((s) => s.name.toLowerCase().includes(matchQuery.toLowerCase()))
            .slice(0, 8);
          setMentionItems((prev) => {
            const fileItems = prev.filter((i) => i.type !== "symbol");
            const symbolItems: MentionItem[] = filtered.map((s) => ({
              id: `symbol:${s.file_path}:${s.name}`,
              label: s.name,
              type: "symbol",
              description: `${s.file_path.split(/[\\/]/).pop()}:${s.start_line}`,
              path: s.file_path,
              line: s.start_line,
            }));
            return [...fileItems, ...symbolItems].slice(0, 15);
          });
        })
        .catch(() => {
          // LSP not active for this file — file-only mentions are fine
        });
    }, []);
  
  const updateMentionMenu = useCallback((value: string, cursorPos: number) => {
    // Find the last @ or # before cursor
    const beforeCursor = value.slice(0, cursorPos);
    const lastAt = beforeCursor.lastIndexOf("@");
    const lastHash = beforeCursor.lastIndexOf("#");
    const triggerPos = Math.max(lastAt, lastHash);

    if (triggerPos === -1) {
      setMentionVisible(false);
      return;
    }

    // Check if trigger is at start or after whitespace
    if (triggerPos > 0 && !/\s/.test(value[triggerPos - 1])) {
      setMentionVisible(false);
      return;
    }

    const query = beforeCursor.slice(triggerPos + 1).toLowerCase();
    // If query contains space, close menu
    if (query.includes(" ") || query.includes("\n")) {
      setMentionVisible(false);
      return;
    }

    // Support `@file:line` references — strip the `:line` suffix for matching
    // (e.g. `chat:42` matches the file `chat` and references line 42)
    const lineRefMatch = query.match(/^(.+?):(\d+)$/);
    const matchQuery = lineRefMatch ? lineRefMatch[1] : query;
    const lineRef = lineRefMatch ? parseInt(lineRefMatch[2], 10) : undefined;

    setMentionQuery(query);
    setMentionTriggerStart(triggerPos);
    setMentionTriggerPos({ top: 60, left: Math.min(triggerPos * 7, 300) });
    setMentionIndex(0);

    // Build items list
    const items: MentionItem[] = [];

    // Add special commands
    for (const cmd of SPECIAL_COMMANDS) {
      if (cmd.label.toLowerCase().includes(query)) {
        items.push(cmd);
      }
    }

    // Add matching files AND directories (limit to 20)
    // Show directories first, then files — directories get a "folder" type
    const matched = projectFiles
      .filter((f) => f.name.toLowerCase().includes(matchQuery) || f.path.toLowerCase().includes(matchQuery))
      .sort((a, b) => {
        // Directories first
        if (a.is_dir && !b.is_dir) return -1;
        if (!a.is_dir && b.is_dir) return 1;
        return a.name.localeCompare(b.name);
      })
      .slice(0, 20);
    for (const f of matched) {
      items.push({
        id: f.path,
        label: f.name,
        type: f.is_dir ? "folder" : "file",
        description: f.path,
        path: f.path,
        line: lineRef,
      });
    }

    setMentionItems(items.slice(0, 15));
    setMentionVisible(items.length > 0);

    // Async enrichment: merge symbols of the currently open file so the user
    // can `@symbolName` a function/class. Best-effort — if the LSP is not
    // running for this file, the menu simply keeps file results only.
    loadMentionSymbols(matchQuery);
  }, [projectFiles, loadMentionSymbols]);

  const handleMentionSelect = useCallback((item: MentionItem) => {
    const before = input.slice(0, mentionTriggerStart);
    const afterTrigger = input.slice(mentionTriggerStart + 1 + mentionQuery.length);

    if ((item.type === "file" || item.type === "folder" || item.type === "symbol") && item.path) {
      // Add to attached files (files, folders and symbols share this state)
      const isDir = item.type === "folder";
      // Symbols attach the file at the definition line; show `@name:line` in text
      const refLabel = item.type === "symbol" ? item.label : item.line ? `${item.label}:${item.line}` : item.label;
      if (!attachedFiles.find((f) => f.path === item.path && f.line === item.line)) {
        setAttachedFiles((prev) => [...prev, { name: item.label, path: item.path!, is_dir: isDir, line: item.line }]);
      }
      // Replace @filename with chip marker in text
      setInput(before + `[${refLabel}] ` + afterTrigger);
    } else {
      // For commands like @codebase, just replace with the command text
      setInput(before + `@${item.label} ` + afterTrigger);
    }

    setMentionVisible(false);
    setMentionTriggerStart(-1);
    textareaRef.current?.focus();
  }, [input, mentionTriggerStart, mentionQuery, attachedFiles]);

  const handleInputChange = useCallback((e: React.ChangeEvent<HTMLTextAreaElement>) => {
    const val = e.target.value;
    const cursorPos = e.target.selectionStart ?? val.length;
    setInput(val);

    // Debounce mention menu update
    if (mentionDebounceRef.current) clearTimeout(mentionDebounceRef.current);
    mentionDebounceRef.current = window.setTimeout(() => {
      // Check for slash command at start of line or after whitespace
      const beforeCursor = val.slice(0, cursorPos);
      const lastNewline = beforeCursor.lastIndexOf("\n");
      const lineStart = lastNewline + 1;
      const lineBeforeCursor = beforeCursor.slice(lineStart);

      // Slash command: line starts with / and no space yet
      if (lineBeforeCursor.startsWith("/") && !lineBeforeCursor.slice(1).includes(" ")) {
        const query = lineBeforeCursor.slice(1).toLowerCase();
        const commands: SlashMenuItem[] = builtinCommands
          .filter((c) => c.name.includes(query) || c.description.toLowerCase().includes(query))
          .map((c) => ({
            key: `cmd:${c.name}`,
            trigger: `/${c.name}`,
            label: c.description,
            hint: c.args_hint,
            tag: COMMAND_GROUP_LABEL[c.group],
            command: c,
          }));
        const matchedSkills: SlashMenuItem[] = skills
          .filter((s) => s.trigger.toLowerCase().includes(query) || s.name.toLowerCase().includes(query))
          .map((s) => ({
            key: `skill:${s.trigger}`,
            trigger: s.trigger,
            label: s.description || s.name,
            hint: "",
            tag: s.mode,
            skill: s,
          }));
        const extensions=contributions(studio.owner).filter(c=>c.trigger.includes(query) || c.description.toLowerCase().includes(query))
          .map(c=>({key:"ext:"+c.trigger,trigger:c.trigger,label:c.description,hint:c.plugin,tag:c.tag}));
        const matched = [...commands, ...matchedSkills, ...extensions];
        setSlashMenuItems(matched);
        setSlashMenuVisible(matched.length > 0);
        setSlashMenuIndex(0);
        setSlashTriggerStart(lineStart);
        // Close mention menu when slash menu is open
        setMentionVisible(false);
        return;
      }

      setSlashMenuVisible(false);
      updateMentionMenu(val, cursorPos);
    }, 50);
  }, [updateMentionMenu, skills, builtinCommands,studio.owner]);

  const handleSlashSelect = useCallback((item: SlashMenuItem) => {
    // Replace the /query text with the full trigger. Commands that take no
    // arguments get no trailing space, so Enter runs them straight away.
    const before = input.slice(0, slashTriggerStart);
    const afterCmd = input.slice(slashTriggerStart).replace(/^\/\S*/, "");
    const needsArgs = item.command ? item.command.args_hint !== "" : true;
    setInput(before + item.trigger + (needsArgs ? " " : "") + afterCmd);
    setSlashMenuVisible(false);
    setSlashMenuIndex(0);
    textareaRef.current?.focus();
  }, [input, slashTriggerStart]);

  // ── Image attachment handlers ──
  const removeImage = useCallback((index: number) => {
    setAttachedImages((prev) => prev.filter((_, i) => i !== index));
  }, []);

  const handlePaste = useCallback(async (e: React.ClipboardEvent) => {
    const items = e.clipboardData?.items;
    if (!items) return;
    for (let i = 0; i < items.length; i++) {
      const item = items[i];
      if (item.type.startsWith("image/")) {
        e.preventDefault();
        const file = item.getAsFile();
        if (file) {
          if (file.size > MAX_IMAGE_SIZE) {
            setErrorMessage(`Image too large (${(file.size / 1024 / 1024).toFixed(1)}MB). Max ${MAX_IMAGE_SIZE / 1024 / 1024}MB.`);
            return;
          }
          const dataUrl = await readFileAsBase64(file);
          setAttachedImages((prev) => [...prev, dataUrl]);
        }
        return;
      }
    }
  }, []);

  const handleDragOver = useCallback((e: React.DragEvent) => {
    e.preventDefault();
    e.stopPropagation();
    setDragOver(true);
  }, []);

  const handleDragLeave = useCallback((e: React.DragEvent) => {
    e.preventDefault();
    e.stopPropagation();
    setDragOver(false);
  }, []);

  const handleDrop = useCallback(async (e: React.DragEvent) => {
    e.preventDefault();
    e.stopPropagation();
    setDragOver(false);
    // Non-image files are handled by Tauri native file-drop events (real paths).
    // This handler only processes images (pasted/dragged from browser or clipboard).
    const files = e.dataTransfer?.files;
    if (!files) return;
    for (let i = 0; i < files.length; i++) {
      const file = files[i];
      if (file.type.startsWith("image/")) {
        if (file.size > MAX_IMAGE_SIZE) {
          setErrorMessage(`Image too large (${(file.size / 1024 / 1024).toFixed(1)}MB). Max ${MAX_IMAGE_SIZE / 1024 / 1024}MB.`);
          continue;
        }
        const dataUrl = await readFileAsBase64(file);
        setAttachedImages((prev) => [...prev, dataUrl]);
      }
      // Non-image files: skip — Tauri file-drop event handles them with real paths
    }
  }, []);

  const handleImagePicker = useCallback(() => {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = "image/*";
    input.multiple = true;
    input.onchange = async () => {
      const files = input.files;
      if (!files) return;
      for (let i = 0; i < files.length; i++) {
        const file = files[i];
        if (file.size > MAX_IMAGE_SIZE) {
          setErrorMessage(`Image too large (${(file.size / 1024 / 1024).toFixed(1)}MB). Max ${MAX_IMAGE_SIZE / 1024 / 1024}MB.`);
          continue;
        }
        const dataUrl = await readFileAsBase64(file);
        setAttachedImages((prev) => [...prev, dataUrl]);
      }
    };
    input.click();
  }, []);

  // ── Message edit / regenerate ──

  const handleStartEdit = useCallback((index: number) => {
    const msg = messages[index];
    if (msg.role !== "user") return;
    setEditingIndex(index);
    setEditContent(msg.content);
  }, [messages]);

  const handleCancelEdit = useCallback(() => {
    setEditingIndex(null);
    setEditContent("");
  }, []);

  const handleSaveEdit = useCallback(async (index: number) => {
    if (!editContent.trim() || streaming) return;
    const userMessage = editContent.trim();
    setEditingIndex(null);
    setEditContent("");

    // Remove messages from this index onward, then resend
    setMessages((prev) => {
      const updated = prev.slice(0, index);
      updated.push({ role: "user", content: userMessage, timestamp: Date.now() });
      return updated;
    });

    // Resend
    try {
      schedule(false,
        sessionId,
        userMessage,
        mode,
        mode === "agent" ? agentId : undefined,
        undefined,
        planMode || undefined,
        undefined,
        undefined,
        getEffectiveProjectPath() || undefined,
      );
    } catch (err) {
      setOutcome("failed");
      setErrorMessage(String(err));
    }
  }, [editContent, streaming, sessionId, mode, agentId, planMode, getEffectiveProjectPath, schedule]);

  const handleRegenerate = useCallback(async (assistantIndex: number) => {
    if (streaming) return;
    // Find the user message before this assistant message
    let userIndex = assistantIndex - 1;
    while (userIndex >= 0 && messages[userIndex]?.role !== "user") {
      userIndex--;
    }
    if (userIndex < 0) return;
    const userMessage = messages[userIndex].content;

    // Remove messages from userIndex onward, then resend
    setMessages((prev) => {
      const updated = prev.slice(0, userIndex);
      updated.push({ role: "user", content: userMessage, timestamp: Date.now() });
      return updated;
    });

    try {
      schedule(false,
        sessionId,
        userMessage,
        mode,
        mode === "agent" ? agentId : undefined,
        undefined,
        planMode || undefined,
        undefined,
        undefined,
        getEffectiveProjectPath() || undefined,
      );
    } catch (err) {
      setOutcome("failed");
      setErrorMessage(String(err));
    }
  }, [streaming, messages, sessionId, mode, agentId, planMode, getEffectiveProjectPath, schedule]);

  // ── Built-in slash command router ──
  // Intercepted before the text reaches the model: zero tokens, zero API calls.
  // The names come from the Rust registry, and the default branch reports an
  // unknown command instead of silently sending it to the LLM.

  const pushCommandOutput = useCallback((echo: string, output: CommandOutput) => {
    setMessages((prev) => [
      ...prev,
      { role: "user", content: echo },
      { role: "system", content: "", command: output },
    ]);
  }, []);

  useEffect(() => {
    let live = true;
    Promise.all([getSessionMessages(sessionId), getSessionOverrides(sessionId)])
      .then(([msgs, ov]) => {
        if (!live) return;
        const snapshot = msgs.map(m => ({ role: m.role as Message["role"], content: m.content }));
        setHistoryStart(historyOffset(msgs.length));
        savedHistory.current.add(snapshot);
        setMessages(snapshot);
        setSessionModelOverride(ov?.model ?? "");
        setSessionEffort(ov?.effort ?? "");
        setLevels(ov?.effort_levels ?? []);
      }).catch(err => { if (live) setErrorMessage(String(err)); })
      .finally(() => { if (live) setLoading(false); });
    return () => { live = false; };
  }, [sessionId]);

  const runBuiltinCommand = useCallback(async (name: string, args: string, echo: string) => {
    const notice = (text: string, ok = true) => pushCommandOutput(echo, { kind: "notice", text, ok });
    const trimmed = args.trim();
    try {
      switch (name) {
        case "help":
          pushCommandOutput(echo, {
            kind: "markdown",
            text: await formatBuiltinHelp(trimmed || undefined),
          });
          return;
        case "context":
          pushCommandOutput(echo, {
            kind: "context",
            usage,
            model: effectiveModel,
            windowTokens: contextWindow,
            messageCount: messages.length,
          });
          return;
        case "cost":
          pushCommandOutput(echo, { kind: "cost", usage, model: effectiveModel, price: modelPrice });
          return;
        case "usage":
          pushCommandOutput(echo, { kind: "usage", usage, model: effectiveModel });
          return;
        case "compact": {
          const report = await compactSessionNow(sessionId, trimmed || undefined);
          if (!report.compacted) {
            notice(report.note, false);
            return;
          }
          // The store was rewritten, so reload the transcript rather than leaving
          // a view that no longer matches what the next turn will see.
          const persisted = await getSessionMessages(sessionId);
          setMessages([
            ...persisted.map((m) => ({ role: m.role as Message["role"], content: m.content })),
            { role: "user", content: echo },
            {
              role: "system",
              content: "",
              command: {
                kind: "notice",
                text: `${report.note}\ntokens ≈ ${report.tokens_before} → ${report.tokens_after}`,
                ok: true,
              },
            },
          ]);
          return;
        }
        case "clear":
          await clearSessionMessages(sessionId);
          setHistoryStart(0);
          setMessages([]);
          setUsage(emptyUsage());
          notice("已清空当前会话历史。");
          return;
        case "rename": {
          const title = await renameSessionTitle(sessionId, trimmed);
          studio.onRename(sessionId, title);
          notice(`会话已重命名为「${title}」。`);
          return;
        }
        case "export": {
          const out = await exportSessionTranscript(sessionId, trimmed || undefined);
          notice(`已导出 ${out.message_count} 条消息（${(out.bytes / 1024).toFixed(1)} KB）\n${out.path}`);
          return;
        }
        case "resume": {
          const list = await getSessions();
          if (!trimmed) {
            if (list.length === 0) {
              notice("还没有可恢复的会话。", false);
              return;
            }
            const rows = list
              .slice(0, 20)
              .map((s, i) => `| ${i + 1} | ${s.title || s.id} | ${s.message_count} | ${s.created_at.slice(0, 16).replace("T", " ")} |`)
              .join("\n");
            pushCommandOutput(echo, {
              kind: "markdown",
              text: `用 \`/resume <序号>\` 或 \`/resume <名称片段>\` 切换。\n\n| # | 标题 | 消息 | 创建 |\n| --- | --- | --- | --- |\n${rows}`,
            });
            return;
          }
          const index = Number(trimmed);
          const target =
            Number.isInteger(index) && index >= 1 && index <= list.length
              ? list[index - 1]
              : list.find((s) => s.id === trimmed)
                ?? list.find((s) => s.title.toLowerCase().includes(trimmed.toLowerCase()));
          if (!target) {
            notice(`没有找到会话「${trimmed}」。用 /resume 查看列表。`, false);
            return;
          }
          studio.onSelect(target.id);
          return;
        }
        case "memory": {
          const dest = await appendQuickMemory(trimmed, true);
          notice(`已写入${dest}：${trimmed}`);
          return;
        }
        case "model": {
          if (!trimmed) {
            const ov = await getSessionOverrides(sessionId);
            const levels = ov?.effort_levels.join(" | ") || "low | medium | high | max";
            pushCommandOutput(echo, {
              kind: "markdown",
              text: [
                `当前模型：\`${effectiveModel || "未设置"}\`（${sessionModelOverride ? "本会话覆盖" : "全局设置"}）`,
                `推理强度：\`${sessionEffort || "默认"}\``,
                "",
                `- \`/model <模型名>\` 只对本会话生效，不改全局配置`,
                `- \`/model clear\` 清除覆盖，回到全局设置`,
                `- \`/effort <${levels}>\` 调整思考开关与 API 调用预算`,
              ].join("\n"),
            });
            return;
          }
          const clearing = /^(clear|reset|default)$/i.test(trimmed);
          const effective = await setSessionModel(sessionId, clearing ? undefined : trimmed);
          setSessionModelOverride(effective);
          notice(clearing
            ? "已清除本会话模型覆盖，回到全局设置。"
            : `本会话模型已切换为 ${effective}（不影响全局设置）。`);
          return;
        }
        case "effort": {
          if (!trimmed) {
            const ov = await getSessionOverrides(sessionId);
            const levels = ov?.effort_levels.join(" | ") || "low | medium | high | max";
            notice(`当前推理强度：${sessionEffort || "默认"}。可选：${levels}；/effort clear 恢复默认。`);
            return;
          }
          const level = await saveEffort(sessionId, trimmed);
          setSessionEffort(level);
          notice(level ? `本会话推理强度已设为 ${level}。` : "已恢复默认推理强度。");
          return;
        }
        default:
          notice(`未知命令 /${name}。输入 /help 查看全部。`, false);
      }
    } catch (err) {
      // Tauri rejects with a string, and these strings are user-facing usage hints.
      notice(err instanceof Error ? err.message : String(err), false);
    }
  }, [
    pushCommandOutput,
    studio.onSelect, studio.onRename, projectPath,
    usage,
    effectiveModel,
    contextWindow,
    modelPrice,
    messages.length,
    sessionId,
    sessionModelOverride,
    sessionEffort,
  ]);

  const handleSend = useCallback(async () => {
    if (!input.trim() || streaming || loading || !sessionId) return;
    setModelMenu(false);
    if (textareaRef.current) textareaRef.current.style.height = "";

    setBudgetExhausted(null); // Clear budget exhausted state

    let userMessage = input.trim();
    // Separate file paths from directory paths
    // `@file:line` references are sent as `path:line` so the backend can inject
    // only the referenced line and its surroundings
    const contextFilePaths = attachedFiles
      .filter((f) => !f.is_dir)
      .map((f) => (f.line ? `${f.path}:${f.line}` : f.path));
    const contextFolderPaths = attachedFiles.filter((f) => f.is_dir).map((f) => f.path);
    const imageUrls = attachedImages.length > 0 ? [...attachedImages] : undefined;
    setInput("");
    setAttachedFiles([]);
    setAttachedImages([]);
    setMentionVisible(false);
    setSlashMenuVisible(false);

    // ── `#` quick memory ──
    // A bare `#symbol` is still a symbol mention; a note is `#` followed by text
    // containing whitespace, which a mention query can never be.
    if (userMessage.startsWith("#") && /\s/.test(userMessage.slice(1))) {
      const entry = userMessage.slice(1).trim();
      try {
        const dest = await appendQuickMemory(entry, true);
        pushCommandOutput(userMessage, { kind: "notice", text: `已写入${dest}：${entry}`, ok: true });
      } catch (err) {
        pushCommandOutput(userMessage, {
          kind: "notice",
          text: err instanceof Error ? err.message : String(err),
          ok: false,
        });
      }
      return;
    }

    // ── Slash command detection ──
    if (userMessage.startsWith("/")) {
      const parts = userMessage.split(/\s+(.*)/s);
      const trigger = parts[0]; // "/review"
      const arguments_ = parts[1] || "";

      // Built-in commands win over skills and never reach the model.
      const builtin = builtinCommands.find((c) => `/${c.name}` === trigger.toLowerCase());
      if (builtin) {
        if (builtin.args_required && !arguments_.trim()) {
          pushCommandOutput(userMessage, {
            kind: "notice",
            text: `/${builtin.name} 需要参数。用法：/${builtin.name} ${builtin.args_hint}`,
            ok: false,
          });
          return;
        }
        await runBuiltinCommand(builtin.name, arguments_, userMessage);
        return;
      }

      const skill = skills.find((s) => s.trigger === trigger);
      if (skill) {
        // Gather template variables from the editor
        const editor = (window as any).__neocoder_editor;
        const selection = editor?.getSelection?.() || "";
        const filePath = editor?.getFilePath?.() || "";
        const projectPathFromEditor = getEffectiveProjectPath();

        try {
          const result = await executeSkill({
            trigger,
            selection: selection || undefined,
            file_path: filePath || undefined,
            project_path: projectPathFromEditor || undefined,
            arguments: arguments_ || undefined,
          });

          if (result) {
            // Auto-switch mode and agent based on skill config
            setMode(result.mode as "ask" | "edit" | "agent");
            if (result.agent) {
              setAgentId(result.agent);
            }

            const renderedMessage = result.rendered_message;
            setMessages((prev) => [...prev, { role: "user", content: userMessage }]);

            // Reset agent observability state
            if (result.mode === "agent") {
              setAgentProgress(null);
              setAgentLogs([]);
              setThinkingText("");
              setTrimNotice(null);
              setTodoList([]);
              setFileChanges([]);
            }

            schedule(false,
              sessionId,
              renderedMessage,
              result.mode,
              result.mode === "agent" ? (result.agent || agentId) : undefined,
              contextFilePaths.length > 0 ? contextFilePaths : undefined,
              planMode || undefined,
              imageUrls,
              contextFolderPaths.length > 0 ? contextFolderPaths : undefined,
              projectPathFromEditor || undefined,
            );
            return;
          }
        } catch (err) {
          const errMsg = err instanceof Error ? err.message : String(err);
          setOutcome("failed");
          setErrorMessage(`Failed to execute skill: ${errMsg}`);
          return;
        }
      }
    }

    if(userMessage.startsWith("/")){
      const [trigger,args=""]=userMessage.split(/\s+(.*)/s);
      const command=contributions(studio.owner).find(c=>c.trigger===trigger);
      if(command){
        const expanded=command.prompt.includes("{{args}}")?command.prompt.replaceAll("{{args}}",()=>args):command.prompt+"\n"+args;
        if(!confirm(command.plugin+" · "+trigger+" 将按当前模式发送以下内容，是否继续？\n"+expanded)){
          setInput(userMessage);setAttachedFiles(attachedFiles);setAttachedImages(attachedImages);return;
        }
        userMessage=expanded;
      }
    }

    // ── Normal message flow ──
    setMessages((prev) => [...prev, { role: "user", content: userMessage }]);

    // Reset agent observability state
    if (mode === "agent") {
      setAgentProgress(null);
      setAgentLogs([]);
      setThinkingText("");
      setTrimNotice(null);
      setTodoList([]);
      setFileChanges([]);
    }

    setErrorMessage(null);
    try {
      schedule(false,
        sessionId,
        userMessage,
        mode,
        mode === "agent" ? agentId : undefined,
        contextFilePaths.length > 0 ? contextFilePaths : undefined,
        planMode || undefined,
        imageUrls,
        contextFolderPaths.length > 0 ? contextFolderPaths : undefined,
        getEffectiveProjectPath() || undefined,
      );
    } catch (err) {
      const errMsg = err instanceof Error ? err.message : String(err);
      setOutcome("failed");
      setErrorMessage(`Failed to send message: ${errMsg}`);
    }
  }, [
    input,
    loading,
    streaming,
    sessionId,
    mode,
    agentId,
    attachedFiles,
    attachedImages,
    planMode,
    skills,
    builtinCommands,
    studio.owner,
    runBuiltinCommand,
    pushCommandOutput,
    projectPath,
    getEffectiveProjectPath,
    schedule,
  ]);

  const handleCancel = useCallback(async () => {
    const current=queue.snapshot().jobs.find(j=>j.session===sessionId);
    if(current && pendingJob(current)){queue.cancel(current.id);return;}
    setStopping(true);
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      await invoke("cancel_agent", { sessionId });
      setBudgetExhausted(null);
    } catch (err) {
      setStopping(false);
      setErrorMessage(String(err));
    }
  }, [sessionId]);

  // C1: Agent 暂停 / 恢复
  const handlePause = useCallback(async () => {
    if (mode !== "agent") return;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      await invoke("pause_agent", { sessionId });
      setPaused(true);
    } catch {
      // Not in Tauri
    }
  }, [sessionId, mode]);

  const handleResume = useCallback(async () => {
    if (mode !== "agent") return;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      await invoke("resume_agent", { sessionId });
      setPaused(false);
    } catch {
      // Not in Tauri
    }
  }, [sessionId, mode]);

  const handleContinue = useCallback(async () => {
    if (streaming || !budgetExhausted) return;
    setBudgetExhausted(null);
    setMessages((prev) => [...prev, { role: "user" as const, content: "Continue with the remaining tasks." }]);
    if (mode === "agent") {
      setAgentProgress(null);
      setAgentLogs([]);
      setThinkingText("");
      setTrimNotice(null);
      setTodoList([]);
      setFileChanges([]);
    }
    try {
      schedule(true,
        sessionId,
        "Continue with the remaining tasks.",
        mode,
        mode === "agent" ? agentId : undefined,
        undefined,
        planMode || undefined,
        undefined,
        undefined,
        getEffectiveProjectPath() || undefined,
      );
    } catch (err) {
      const errMsg = err instanceof Error ? err.message : String(err);
      setOutcome("failed");
      setErrorMessage(`Failed to continue: ${errMsg}`);
    }
  }, [streaming, budgetExhausted, sessionId, mode, agentId, planMode, getEffectiveProjectPath, schedule]);

  useEffect(() => {
    if (studio.selected && needsInput && !studio.visible) studio.onChat();
  }, [needsInput, studio.selected]);

  async function handleAnswerQuestion(answers: string[]) {
    if (!questionDialog) return;
    await answerAgentQuestion(questionDialog.question_id, answers);
    setQuestionDialog(null);
  }

  async function handleApprovePlan(editedSteps?: PlanStep[]) {
    if (!planDialog) return;
    await approvePlan(planDialog.plan.session_id, editedSteps);
    setPlanDialog(null);
  }

  async function handleRejectPlan(reason: string) {
    if (!planDialog) return;
    await rejectPlan(planDialog.plan.session_id, reason || undefined);
    setPlanDialog(null);
  }

  async function handleSkipPlan() {
    if (!planDialog) return;
    await skipPlan(planDialog.plan.session_id);
    setPlanDialog(null);
  }

  function handleKeyDown(e: React.KeyboardEvent) {
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    // When the slash menu is open, intercept arrow keys / Enter / Escape
    if (slashMenuVisible && slashMenuItems.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setSlashMenuIndex((prev) => (prev + 1) % slashMenuItems.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setSlashMenuIndex((prev) => (prev - 1 + slashMenuItems.length) % slashMenuItems.length);
        return;
      }
      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        handleSlashSelect(slashMenuItems[slashMenuIndex] ?? slashMenuItems[0]);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setSlashMenuVisible(false);
        return;
      }
    }
    // When mention menu is open, intercept arrow keys / Enter / Escape
    if (mentionVisible && mentionItems.length > 0) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setMentionIndex((prev) => (prev + 1) % mentionItems.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setMentionIndex((prev) => (prev - 1 + mentionItems.length) % mentionItems.length);
        return;
      }
      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        handleMentionSelect(mentionItems[mentionIndex]);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setMentionVisible(false);
        return;
      }
    }
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      handleSend();
    }
  }

  function suggest(text: string) {
    setInput(value => value ? value + "\n" + text : text);
    textareaRef.current?.focus();
  }

  const visibleStart = historyOffset(messages.length, historyStart, editingIndex);
  return <>
    {(studio.selected || editingIndex !== null || needsInput) && <main className={`conversation${studio.docked ? " docked" : ""}${messages.length ? "" : " empty"}`}
      style={{ display: studio.visible ? "flex" : "none", width: studio.docked ? studio.panelWidth : undefined }}>
      {studio.docked && <div className="side-panel-resizer" onMouseDown={studio.onResize}/>}
      <div className={`chat-panel${dragOver ? " drag-over" : ""}`} onDrop={handleDrop} onDragOver={handleDragOver} onDragLeave={handleDragLeave}>
      {!studio.rail && <button className="quick-new" onClick={() => studio.onNew()} title="新建任务"><SquarePen size={16}/></button>}
      {studio.tree && <div className="tree-strip">
        <GitBranch size={14}/><span title={studio.tree.path}>{studio.tree.branch}</span>
        <button onClick={() => navigator.clipboard.writeText(studio.tree!.path)}>复制目录</button>
        <button disabled={streaming || loading} onClick={studio.onRelease} title="只移除干净的工作树，保留分支">移除工作树</button>
      </div>}
      <div className="chat-messages">
        {!messages.length && <div className="start-task">
          <div className="start-mark"><Sparkles size={23} strokeWidth={1.7}/></div>
          <h1>今天想完成什么任务？</h1>
          <button onClick={projectPath ? studio.onManage : studio.onOpen}>
            <FolderOpen size={16}/>{projectPath?.split(/[\\/]/).pop() || "打开项目"}<ChevronDown size={14}/>
          </button>
        </div>}

        {agentProgress && <AgentProgressBar progress={agentProgress} />}

        {trimNotice && <div className="trim-notice">{trimNotice}</div>}

        <EditRoot.Provider value={projectPath || ""}>
        {visibleStart > 0 && <button className="older-messages"
          onClick={() => setHistoryStart(Math.max(0, visibleStart - historyPage))}>
          加载更早消息 · 剩余 {visibleStart} 条
        </button>}
        {messages.slice(visibleStart).map((msg, index) => {
          const i = visibleStart + index;
          return (
          <div key={i} className={`chat-message ${msg.role}`}>
            <div className="chat-message-header">
              <span className="chat-message-role">
                {msg.role === "user" ? "你"
                  : msg.role === "thinking" ? "NeoCoder"
                  : msg.role === "tool" ? "Agent"
                  : msg.role === "system" ? "命令"
                  : "NeoCoder"}
              </span>
              <div className="chat-message-actions">
                {msg.role === "user" && editingIndex !== i && (
                  <button
                    className="chat-message-action-btn"
                    onClick={() => handleStartEdit(i)}
                    title="Edit message"
                  >
                    <Pencil size={13}/>
                  </button>
                )}
                {msg.role === "user" && (
                  <button
                    className="chat-message-action-btn"
                    onClick={async () => {
                      if (streaming || loading) return;
                      const newSessionId = await forkSession(sessionId, i);
                      if (newSessionId) {
                        studio.onSelect(newSessionId);
                      }
                    }}
                    title="Branch from here (create new session from this point)"
                  >
                    <GitFork size={13}/>
                  </button>
                )}
                {msg.role === "assistant" &&
                  i === messages.length - 1 &&
                  !streaming &&
                  messages[i - 1]?.role === "user" && (
                    <button
                      className="chat-message-action-btn"
                      onClick={() => handleRegenerate(i)}
                      title="Regenerate response"
                    >
                      <RefreshCw size={13}/>
                    </button>
                  )}
              </div>
            </div>
            <div className="chat-message-content">
              {editingIndex === i ? (
                <div className="chat-message-edit-area">
                  <textarea
                    className="chat-message-edit-input"
                    value={editContent}
                    onChange={(e) => setEditContent(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
                        e.preventDefault();
                        handleSaveEdit(i);
                      }
                      if (e.key === "Escape") handleCancelEdit();
                    }}
                    autoFocus
                  />
                  <div className="chat-message-edit-btns">
                    <button
                      className="chat-message-edit-cancel"
                      onClick={handleCancelEdit}
                    >
                      Cancel
                    </button>
                    <button
                      className="chat-message-edit-save"
                      onClick={() => handleSaveEdit(i)}
                    >
                      Save & Send
                    </button>
                  </div>
                </div>
              ) : msg.role === "system" ? (
                msg.command ? (
                  <CommandOutputView
                    output={msg.command}
                    markdown={(text) => (
                      <ReactMarkdown components={markdownComponents}>{text}</ReactMarkdown>
                    )}
                  />
                ) : (
                  <ReactMarkdown components={markdownComponents}>{msg.content}</ReactMarkdown>
                )
              ) : msg.role === "assistant" ? (
                <ReactMarkdown components={markdownComponents}>
                  {msg.content}
                </ReactMarkdown>
              ) : msg.role === "thinking" ? (
                <ThinkingBubble content={msg.content} />
              ) : msg.role === "tool" ? (
                <ToolCard
                  toolName={msg.toolName || ""}
                  arguments={msg.toolCalls?.[0]?.arguments}
                  result={msg.toolResult}
                  isRunning={msg.isRunning}
                  durationMs={msg.durationMs}
                  isRetry={msg.isRetry}
                />
              ) : (
                msg.content
              )}
            </div>
          </div>
        );})}
        </EditRoot.Provider>
        {todoList.length > 0 && <TodoListCard todos={todoList} />}
        {fileChanges.length > 0 && <button className="review-link" onClick={studio.onReview}>
          <FileDiff size={16}/>{fileChanges.length} 个文件已修改 · {studio.reviewOpen ? "关闭审查" : "查看变更"}<ChevronRight size={15}/>
        </button>}
        {job && (queued || job.phase==="interrupted" || job.phase==="failed") &&
          <button className="review-link" onClick={()=>studio.onQueue(true)}>
            <ListChecks size={15}/>{queued ? waitReason(job,queue.snapshot().jobs) : job.phase==="failed"?"执行失败":"等待恢复"} · 打开任务中心
          </button>}
        {streaming && !queued && messages[messages.length - 1]?.role !== "assistant" && (
          <div className="chat-message assistant">
            <div className="chat-message-header">
              <span className="chat-message-role">NeoCoder</span>
            </div>
            <div className="chat-typing">
              <span className="typing-dot" />
              <span className="typing-dot" />
              <span className="typing-dot" />
            </div>
          </div>
        )}
        <div ref={messagesEndRef} />
      </div>

      {agentLogs.length > 0 && <ExecutionReport logs={agentLogs}/>}
      {agentLogs.length > 0 && <LogPanel logs={agentLogs} open={logPanelOpen} onToggle={() => setLogPanelOpen(!logPanelOpen)} />}

      {configureRun && mode === "agent" && !streaming && <AutonomyPanel
        key={memoryRoot} project={memoryRoot} value={autonomy}
        apply={next=>{setAutonomy(next);setConfigureRun(false);}}
        close={()=>setConfigureRun(false)}/>}
      {studio.sharedBusy && <div className="shared-warning">其他任务正在使用此目录。并行修改同一文件可能冲突，建议新建独立工作树。</div>}
      {errorMessage && (
        <div className="chat-error-banner">
          <span className="chat-error-icon">⚠</span>
          <span className="chat-error-text">{errorMessage}</span>
          <button className="chat-error-close" onClick={() => setErrorMessage(null)}>✕</button>
        </div>
      )}

      <div
        className="chat-input-area"
        onDrop={handleDrop}
        onDragOver={handleDragOver}
      >
        {/* Attached file chips */}
        {attachedFiles.length > 0 && (
          <div className="chat-attached-files">
            {attachedFiles.map((f) => (
              <span key={f.path + (f.line ? `:${f.line}` : "")} className="mention-chip">
                {f.is_dir ? "📁" : "📄"} {f.name}
                {f.line ? <span className="mention-chip-line">:{f.line}</span> : null}
                <button
                  className="mention-chip-remove"
                  onClick={() => setAttachedFiles((prev) => prev.filter((x) => !(x.path === f.path && x.line === f.line)))}
                >×</button>
              </span>
            ))}
          </div>
        )}

        {/* Attached image previews */}
        {attachedImages.length > 0 && (
          <div className="chat-attached-images">
            {attachedImages.map((dataUrl, idx) => (
              <div key={idx} className="image-chip">
                <img src={dataUrl} alt={`Attachment ${idx + 1}`} className="image-chip-preview" />
                <button
                  className="image-chip-remove"
                  onClick={() => removeImage(idx)}
                  title="Remove image"
                >×</button>
              </div>
            ))}
          </div>
        )}

        {/* Mention autocomplete menu */}
        <MentionMenu
          visible={mentionVisible}
          items={mentionItems}
          selectedIndex={mentionIndex}
          position={mentionTriggerPos}
          onSelect={handleMentionSelect}
        />

        {/* Slash-command menu: built-in commands first, then user skills */}
        {slashMenuVisible && slashMenuItems.length > 0 && (
          <div className="mention-menu skill-menu" style={{ bottom: 60, left: 0 }}>
            {slashMenuItems.map((item, idx) => (
              <div
                key={item.key}
                className={`mention-item skill-menu-item ${idx === slashMenuIndex ? "selected" : ""}`}
                onMouseDown={(e) => {
                  e.preventDefault();
                  handleSlashSelect(item);
                }}
              >
                <span className="mention-icon">{item.command ? "⌘" : "⚡"}</span>
                <div className="mention-info">
                  <span className="mention-label">
                    {item.trigger}
                    {item.hint && <span className="slash-args-hint"> {item.hint}</span>}
                  </span>
                  {item.label && <span className="mention-desc">{item.label}</span>}
                </div>
                <span className="mention-type-tag">{item.tag}</span>
              </div>
            ))}
          </div>
        )}

        <textarea
          ref={textareaRef}
          className="chat-input"
          rows={2}
          placeholder="描述任务，输入 @ 引用文件，/ 查看命令…"
          value={input}
          onChange={handleInputChange}
          onKeyDown={handleKeyDown}
          onPaste={handlePaste}
          disabled={streaming || loading}
          onInput={e => { const el = e.currentTarget; el.style.height = "auto"; el.style.height = Math.min(el.scrollHeight, 180) + "px"; }}
        />
        <div className="chat-input-actions">
          <div className="chat-mode-selector">
            <select
              className="settings-select"
              aria-label="工作模式" disabled={streaming}
              value={mode}
              onChange={e => { setMode(e.target.value as typeof mode); setPlanMode(false); }}
            >
              <option value="ask">Ask</option>
              <option value="edit">Edit</option>
              <option value="agent">Agent</option>
            </select>
            {mode === "agent" && agents.length > 0 && (
              <select
                className="settings-select"
                aria-label="Agent" disabled={streaming}
                value={agentId}
                onChange={(e) => setAgentId(e.target.value)}
              >
                {agents.map((a) => (
                  <option key={a.id} value={a.id} title={a.description}>
                    {a.name}
                  </option>
                ))}
              </select>
            )}
          </div>

          <button
            className="chat-image-btn"
            onClick={handleImagePicker}
            title="添加图片，也可粘贴或拖放"
            disabled={streaming}
          >
            <Paperclip size={16}/>
          </button>
          {mode === "agent" && (
            <button
              className={`chat-plan-btn ${planMode ? "active" : ""}`}
              aria-pressed={planMode} onClick={() => setPlanMode(!planMode)}
              title="规划模式（只读分析）"
              disabled={streaming}
            >
              {planMode ? "Plan ON" : "Plan"}
            </button>
          )}
          {mode === "agent" && <button className={autonomy ? "chat-plan-btn active" : "chat-plan-btn"}
            disabled={streaming || !projectPath} aria-expanded={configureRun}
            title={projectPath ? "智能上下文、协作规划与自动验证" : "请先打开项目"}
            onClick={()=>setConfigureRun(open=>!open)}>
            {autonomy ? "自主 · " + (autonomy.check || (autonomy.teamwork ? "规划" : "上下文")) : "自主"}
          </button>}
          <button className="model-toggle" aria-expanded={modelMenu} disabled={streaming}
            onClick={() => setModelMenu(v => !v)} title="模型与推理强度">
            <span>{effectiveModel || "默认模型"}{sessionEffort && " · " + sessionEffort}</span><ChevronDown size={13}/>
          </button>
          {modelMenu && <form className="model-menu" onKeyDown={e => { if (e.key === "Escape") { e.stopPropagation(); setModelMenu(false); } }}
            onSubmit={async e => {
              e.preventDefault();
              const form = new FormData(e.currentTarget);
              const id = sessionId;
              try {
                const model = String(form.get("model")).trim();
                const effort = String(form.get("effort") || "");
                if (model !== sessionModelOverride) {
                  const next = await setSessionModel(id, model || undefined);
                  if (activeId.current !== id) return;
                  setSessionModelOverride(next);
                }
                if (levels.length && effort !== sessionEffort) {
                  const next = await saveEffort(id, effort || undefined);
                  if (activeId.current !== id) return;
                  setSessionEffort(next);
                }
                setModelMenu(false);
              } catch (err) { setErrorMessage(String(err)); }
            }}>
            <label>会话模型<input autoFocus name="model" placeholder={chatModel || "留空使用默认模型"} defaultValue={sessionModelOverride}/></label>
            {levels.length > 0 && <label>推理强度<select name="effort" defaultValue={sessionEffort}>
              <option value="">默认</option>{levels.map(l => <option key={l}>{l}</option>)}
            </select></label>}
            {effectiveModel && <small>上下文窗口 {contextWindow > 0 ? contextWindow.toLocaleString() : modelContextWindow(effectiveModel)}</small>}
            <div><button type="button" onClick={() => setModelMenu(false)}>取消</button><button type="submit">应用</button></div>
          </form>}
          <button className="model-toggle" aria-label="调度设置与任务依赖" title="调度设置与任务依赖" onClick={()=>studio.onQueue(true)}>
            <ListChecks size={15}/>{!streaming && (studio.options.deps.length || studio.options.priority!==1 || studio.options.retries) ? "已配置" : ""}
          </button>
          {!streaming && <button className="chat-send-btn" title="发送 (Enter)" onClick={handleSend}
            disabled={!input.trim() || loading || !sessionId}><ArrowUp size={18}/></button>}
          {streaming && (
            <button
              className="chat-cancel-btn"
              onClick={handleCancel} disabled={stopping}
              title="取消当前任务"
            >
              {queued ? "取消排队" : stopping ? "停止中…" : "■ 停止"}
            </button>
          )}
          {streaming && !queued && mode === "agent" && (
            paused ? (
              <button
                className="chat-continue-btn"
                onClick={handleResume}
                title="Resume agent"
              >
                <Play size={13} /> Resume
              </button>
            ) : (
              <button
                className="chat-pause-btn"
                onClick={handlePause}
                title="Pause agent"
              >
                <Pause size={13} /> Pause
              </button>
            )
          )}
          {budgetExhausted && !streaming && (
            <button
              className="chat-continue-btn"
              onClick={handleContinue}
              title={`Iteration budget exhausted (${budgetExhausted.maxIterations}). Click to continue.`}
            >
              ▶ Continue
            </button>
          )}
        </div>
      </div>

      {!messages.length && <div className="starter-actions">
        {projectPath && !studio.tree && <button onClick={() => studio.onNew(true)} title="从 HEAD 创建新分支，不复制未提交修改"><GitBranch size={15}/>新建独立任务</button>}
        <button onClick={() => suggest("分析当前项目的架构、主要功能和入口文件。")}><BookOpen size={15}/>分析项目</button>
        <button onClick={() => suggest("查看当前变更，找出可能的错误和回归风险。")}><Bug size={15}/>审查代码</button>
        <button onClick={() => suggest("为当前代码补充测试，覆盖正常流程与边界条件。")}><FlaskConical size={15}/>编写测试</button>
      </div>}
      {studio.selected && questionDialog && (
        <AskQuestionDialog
          payload={questionDialog}
          onAnswer={handleAnswerQuestion}
          onDismiss={() => setQuestionDialog(null)}
        />
      )}

      {studio.selected && planDialog && (
        <PlanCard
          payload={planDialog}
          onApprove={handleApprovePlan}
          onReject={handleRejectPlan}
          onSkip={handleSkipPlan}
          disabled={false}
        />
      )}

      {studio.selected && confirmDialog && (
        <ConfirmDangerDialog
          payload={confirmDialog}
          onAllow={() => {
            answerConfirm(confirmDialog.confirm_id, true);
            setConfirmDialog(null);
          }}
          onDeny={() => {
            answerConfirm(confirmDialog.confirm_id, false);
            setConfirmDialog(null);
          }}
        />
      )}
    </div>
    </main>}
    <aside className="review-pane" style={{ display: studio.reviewOpen ? "flex" : "none", width: studio.panelWidth }}>
      <div className="side-panel-resizer" onMouseDown={studio.onResize}/>
      <ReviewPanel sessionId={sessionId} changes={fileChanges} onFile={studio.onFile} onRefresh={studio.onRefresh} onClose={studio.onReview}
        onHistory={studio.onCheckpoints} project={projectPath} running={streaming}/>
    </aside>
  </>;
}

function mockResponse(message: string, mode: string): string {
  if (message.toLowerCase().includes("hello") || message.toLowerCase().includes("hi")) {
    return "Hello! I'm **NeoCoder**, your AI coding assistant. How can I help you today?";
  }
  if (message.toLowerCase().includes("explain")) {
    return `Here's an explanation of the code:

\`\`\`rust
// This function handles the main request flow
async fn process_request(input: &str) -> Result<String, Error> {
    // Validate input
    if input.is_empty() {
        return Err(Error::EmptyInput);
    }

    // Process asynchronously
    let result = some_async_operation(input).await?;
    Ok(result)
}
\`\`\`

This pattern is common in Rust async applications. Key points:
- Uses \`async/await\` for non-blocking operations
- Returns \`Result\` for error handling
- The \`?\` operator propagates errors automatically`;
  }
  if (mode === "edit") {
    return `I'll make the following changes:

**File**: \`src/main.rs\`

\`\`\`diff
- let x = 5;
+ let x = 10;
\`\`\`

**Reason**: This change updates the initialization value to match the new requirements.`;
  }
  if (mode === "agent") {
    return `**Plan**:
1. 📖 Read the current file structure
2. 🔍 Identify the relevant module
3. ✏️ Apply the changes

Let me start by examining the project...

\`\`\`
📁 src/
  ├── main.rs
  ├── lib.rs
  └── components/
\`\`\`

I've analyzed the code. Here's what I found:

- The main entry point is in \`main.rs\`
- Core logic is in \`lib.rs\`
- The components directory has UI modules`;
  }
  return `I understand you're asking about "${message.substring(0, 50)}..."

Here's my analysis in **${mode}** mode:

\`\`\`typescript
function example() {
  console.log("Hello from NeoCoder!");
}
\`\`\`

Let me know if you need more details!`;
}
