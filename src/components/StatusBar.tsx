import { Folder, FileText, FolderOpen, Search, Cloud, BarChart3, Brain, TrendingUp, MessageSquare, Settings, Sun, Moon, History, Activity, FlaskConical, Bug } from "lucide-react";

interface StatusBarProps {
  llmConnected: boolean;
  projectPath: string;
  fileCount?: number;
  activeView?: string;
  theme?: string;
  onToggleTheme?: () => void;
  onChatClick: () => void;
  onSettingsClick: () => void;
  onSearchClick?: () => void;
  onExplorerClick?: () => void;
  onCloudClick?: () => void;
  onGraphClick?: () => void;
  onMemoryClick?: () => void;
  onInsightsClick?: () => void;
  onCheckpointsClick?: () => void;
  onTimelineClick?: () => void;
  onEvalClick?: () => void;
  onLessonsClick?: () => void;
  /** Open the workspace picker dropdown (clicking the project name) */
  onWorkspaceClick?: () => void;
  /** null = local models disabled; true/false = Ollama health probe result */
  localModelRunning?: boolean | null;
}

export default function StatusBar({
  llmConnected,
  projectPath,
  fileCount,
  activeView,
  theme,
  onToggleTheme,
  onChatClick,
  onSettingsClick,
  onSearchClick,
  onExplorerClick,
  onCloudClick,
  onGraphClick,
  onMemoryClick,
  onInsightsClick,
  onCheckpointsClick,
  onTimelineClick,
  onEvalClick,
  onLessonsClick,
  onWorkspaceClick,
  localModelRunning,
}: StatusBarProps) {
  const projectName = projectPath
    ? projectPath.split(/[\\/]/).pop()
    : "";

  return (
    <div className="status-bar">
      <div className="status-left">
        <div className="status-item" onClick={onExplorerClick} title="Toggle File Explorer (Ctrl+B)">
          <Folder size={13} />
          <span>文件</span>
        </div>
        {fileCount !== undefined && (
          <div className="status-item" title="Open files">
            <FileText size={13} />
            <span>已打开 {fileCount} 个文件</span>
          </div>
        )}
      </div>

      <div className="status-center">
        {projectName && (
          <div
            className="status-item"
            title={`${projectPath} — click to switch workspace`}
            onClick={onWorkspaceClick}
            style={{ cursor: "pointer" }}
          >
            <FolderOpen size={13} />
            <span>{projectName}</span>
          </div>
        )}
      </div>

      <div className="status-right">
        <details className="toolbox" onBlur={e => {
          if (!e.currentTarget.contains(e.relatedTarget)) e.currentTarget.open = false;
        }}>
          <summary>工具与面板 ⌃</summary>
          <div>
            {([
              [Search, "搜索代码", onSearchClick, "search"],
              [Cloud, "后台任务", onCloudClick, "cloud"],
              [BarChart3, "依赖图", onGraphClick, "graph"],
              [History, "检查点", onCheckpointsClick, "checkpoints"],
              [Activity, "执行时间线", onTimelineClick, "timeline"],
              [Brain, "记忆", onMemoryClick, "memory"],
              [TrendingUp, "用量与日志", onInsightsClick, "insights"],
              [FlaskConical, "评估", onEvalClick, "eval"],
              [Bug, "失败经验", onLessonsClick, "lessons"],
              [MessageSquare, "对话", onChatClick, "chat"],
            ] as const).map(([Icon, label, click, view]) => (
              <button key={view} aria-pressed={activeView === view}
                disabled={!projectPath && ["graph", "checkpoints", "search"].includes(view)}
                onClick={e => { e.currentTarget.closest("details")!.open = false; click?.(); }}>
                <Icon size={15}/>{label}
              </button>
            ))}
          </div>
        </details>
        {llmConnected && <span className="live">LLM 已连接</span>}
        {localModelRunning !== undefined && localModelRunning !== null && (
          <div className="status-item" title="Local model (Ollama) status — auto-degrades to remote when offline">
            <span
              className={`status-dot ${localModelRunning ? "connected" : "disconnected"}`}
            />
            <span>{localModelRunning ? "Ollama" : "Ollama Offline"}</span>
          </div>
        )}

        <div className="status-item" onClick={onSettingsClick} title="Settings">
          <Settings size={13} />
        </div>

        <button
          className="theme-toggle-btn"
          onClick={onToggleTheme}
          title={theme === "light" ? "Switch to Dark" : "Switch to Light"}
        >
          {theme === "light" ? <Sun size={14} /> : <Moon size={14} />}
        </button>
      </div>
    </div>
  );
}
