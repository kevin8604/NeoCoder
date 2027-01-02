import { lazy, Suspense, useSyncExternalStore, type ReactNode } from "react";
import {signal} from "./components/workflowStore";
import { auditLabel, audits, listenAudits, onSaved } from "./components/auditStore";
import { MonitorPlay, PanelRight, SquareTerminal, Code2, MessagesSquare, FolderOpen, X, FileDiff } from "lucide-react";
import { useState, useCallback, useEffect, useRef } from "react";
import { GitMerge, ListChecks } from "lucide-react";
import WatchCenter from "./components/WatchCenter";
import TaskWorkspace, { type TaskTree } from "./components/TaskWorkspace";
import StatusBar from "./components/StatusBar";

import ContextMenu from "./components/ContextMenu";

import { PanelLeft, Search, ListTree, Square, MessageSquare, Sparkles, BookOpen, Wrench, Landmark, Shapes, Box, Layers, MapPin, Folder, Tag, Zap, Target, Circle, Braces, FileCode, FileCode2, FileJson, FileText, File, Globe, Database, Coffee, Palette, FileCog, FileType } from "lucide-react";
import { openProject, getLspSymbols, requestCompletion, cycleCompletion, checkLocalModel, activateWorkspace, removeWorkspace, renameWorkspace, type LSPSymbol, type Workspace } from "./hooks/useTauri";

const Settings = lazy(() => import("./components/Settings"));
const SearchPanel = lazy(() => import("./components/SearchPanel"));
const CodeEditor = lazy(() => import("./components/CodeEditor"));
const FileExplorer = lazy(() => import("./components/FileExplorer"));
const CloudAgentPanel = lazy(() => import("./components/CloudAgentPanel"));
const CheckpointPanel = lazy(() => import("./components/CheckpointPanel"));
const AgentTimelinePanel = lazy(() => import("./components/AgentTimelinePanel"));
const EvalPanel = lazy(() => import("./components/EvalPanel"));
const FailureLessonsPanel = lazy(() => import("./components/FailureLessonsPanel"));
const TerminalPanel = lazy(() => import("./components/TerminalPanel"));
const DependencyGraph = lazy(() => import("./components/DependencyGraph"));
const MemoryPanel = lazy(() => import("./components/MemoryPanel"));
const InsightsPanel = lazy(() => import("./components/InsightsPanel"));
const WorkspacePicker = lazy(() => import("./components/WorkspacePicker"));
const loadingTool = <div role="status" className="tool-loading">加载中…</div>;

const PreviewPanel = lazy(() => import("./components/PreviewPanel"));
type View = "preview" | "review" | "editor" | "chat" | "settings" | "search" | "cloud" | "graph" | "memory" | "insights" | "checkpoints" | "timeline" | "eval" | "lessons";
/** Wire names of the backend `Theme` enum mapped to `data-theme` slugs. */
type ThemeSlug = "dark" | "light" | "github-light" | "one-dark" | "solarized-light" | "solarized-dark";
type SplitMode = "none" | "horizontal" | "vertical";

const BACKEND_TO_SLUG: Record<string, ThemeSlug> = {
  Dark: "dark",
  Light: "light",
  GithubLight: "github-light",
  OneDark: "one-dark",
  SolarizedLight: "solarized-light",
  SolarizedDark: "solarized-dark",
};
const SLUG_TO_BACKEND: Record<ThemeSlug, string> = {
  dark: "Dark",
  light: "Light",
  "github-light": "GithubLight",
  "one-dark": "OneDark",
  "solarized-light": "SolarizedLight",
  "solarized-dark": "SolarizedDark",
};

interface OpenFile {
  path: string;
  name: string;
  content: string;
  saved: string;
  revision?: number;
}

// Keep drafts and in-flight work alive after first use. Stateless views may
// opt out to release graph layouts and stop polling when hidden.
function ToolView({ active, release, children }: {
  active: boolean;
  release?: boolean;
  children: ReactNode;
}) {
  const [visited, setVisited] = useState(active);
  useEffect(() => {
    if (active && !release) setVisited(true);
  }, [active, release]);
  if (!active && (release || !visited)) return null;
  return (
    <div className="side-panel-view" style={{ display: active ? "flex" : "none" }}>
      <Suspense fallback={loadingTool}>{children}</Suspense>
    </div>
  );
}

function App() {
  const [activeView, setActiveView] = useState<View>("chat");
  const [rail, setRail] = useState(() => window.innerWidth >= 840);
  useEffect(() => {
    const compact = window.matchMedia("(max-width: 839px)");
    const update = () => setRail(!compact.matches);
    compact.addEventListener("change", update);
    return () => compact.removeEventListener("change", update);
  }, []);
  const [dock, setDock] = useState(false);
  const [editing, setEditing] = useState(false);
  const [running, setRunning] = useState(0);
  const [waiting, setWaiting] = useState(0);
  const reports=useSyncExternalStore(listenAudits,audits);
  const [scope, setScope] = useState<{ id: string; tree?: TaskTree }>({ id: "" });
  const [changeCount, setChangeCount] = useState(0);
  const [taskTitle, setTaskTitle] = useState("");
  const toolsOpen = activeView !== "chat" && activeView !== "editor" && activeView !== "review";
  function selectView(view: View) {
    if (view === "editor" || view === "chat") setEditing(view === "editor");
    setActiveView(view);
    if (window.innerWidth < 840) setRail(false);
  }
  function toggleTool(view: View) {
    selectView(activeView === view ? (editing ? "editor" : "chat") : view);
  };
  const [queueOpen,setQueueOpen]=useState(false);
  const [deliveryOpen, setDeliveryOpen] = useState(false);
  const [settingsReady, setSettingsReady] = useState(false);
  const [project, setProjectPath] = useState<string | null>(null);
  const projectPath = scope.tree?.path || project;
  const root = projectPath || "";
  const [workspaces, setWorkspaces] = useState<Workspace[]>([]);
  const [activeWorkspace, setActiveWorkspace] = useState<Workspace | null>(null);
  const [showWorkspacePicker, setShowWorkspacePicker] = useState(false);
  const [llmConnected, setLlmConnected] = useState(false);
  /** null = local models disabled; true/false = Ollama health probe result */
  const [localModelRunning, setLocalModelRunning] = useState<boolean | null>(null);
  const [showExplorer, setShowExplorer] = useState(true);
  const [showTerminal, setShowTerminal] = useState(false);
  const [terminals, setTerminals] = useState<Record<string, string>>({});
  useEffect(() => {
    if (showTerminal && scope.id && !(scope.id in terminals)) setTerminals(prev => ({ ...prev, [scope.id]: root }));
  }, [showTerminal, scope, root]);
  const [tabs, setTabs] = useState<Record<string, OpenFile[]>>({});
  const [focus, setFocus] = useState<Record<string, string | null>>({});
  const openFiles = tabs[root] || [];
  const activeFile = focus[root] || null;
  const setOpenFiles = useCallback((update: React.SetStateAction<OpenFile[]>) => {
    setTabs(prev => ({ ...prev, [root]: typeof update === "function" ? update(prev[root] || []) : update }));
  }, [root]);
  const setActiveFile = useCallback((file: string | null) => {
    setFocus(prev => ({ ...prev, [root]: file }));
  }, [root]);
  const [contextMenu, setContextMenu] = useState<{
    x: number;
    y: number;
    filePath: string;
  } | null>(null);
  
  // Completion state
  const [completionId, setCompletionId] = useState<string | null>(null);
  const [completionText, setCompletionText] = useState<string | null>(null);
  const [candidateIndex, setCandidateIndex] = useState(0);
  const [candidatesCount, setCandidatesCount] = useState(0);

  // Outline state
  const [showOutline, setShowOutline] = useState(false);
  const [outlineSymbols, setOutlineSymbols] = useState<LSPSymbol[]>([]);
  const [outlineLoading, setOutlineLoading] = useState(false);

  // Theme state (multi-theme: 6 backends; default = dark)
  const [theme, setTheme] = useState<ThemeSlug>("dark");
  // Keybindings scheme, mirrored from backend AppSettings.keybindings
  const [keybindings, setKeybindings] = useState<"default" | "vim">("default");
  // Editor split: none / horizontal (side-by-side) / vertical (stacked)
  const [splitMode, setSplitMode] = useState<SplitMode>("none");
  const [splitFile, setSplitFile] = useState<string | null>(null);

  // Side panel width (persisted across sessions)
  const [panelWidth, setPanelWidth] = useState(() => {
    const saved = localStorage.getItem("neocoder-panel-width");
    const n = saved ? parseInt(saved, 10) : 400;
    return Number.isFinite(n) && n >= 300 && n <= 700 ? n : 400;
  });
  const panelWidthRef = useRef(panelWidth);
  const [resizingPanel, setResizingPanel] = useState(false);

  // Terminal panel height (persisted across sessions)
  const [terminalHeight, setTerminalHeight] = useState(() => {
    const saved = localStorage.getItem("neocoder-terminal-height");
    const n = saved ? parseInt(saved, 10) : 280;
    return Number.isFinite(n) && n >= 100 && n <= 600 ? n : 280;
  });
  const terminalHeightRef = useRef(terminalHeight);
  const [resizingTerminal, setResizingTerminal] = useState(false);

  // Load theme from settings and apply to DOM
  useEffect(() => {
    async function loadTheme() {
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        const s = await invoke<any>("get_settings");
        const t: ThemeSlug = (s?.theme && BACKEND_TO_SLUG[s.theme]) || "dark";
        setTheme(t);
        document.documentElement.setAttribute("data-theme", t);
        setKeybindings(s?.keybindings === "Vim" ? "vim" : "default");
        // Load workspace list + activate the most recent one (if any)
        if (Array.isArray(s.workspaces) && s.workspaces.length > 0) {
          setWorkspaces(s.workspaces);
          const active = s.workspaces.find((w: Workspace) => w.id === s.active_workspace_id)
            ?? s.workspaces[0];
          setActiveWorkspace(active);
          setProjectPath(active.path);
        } else if (Array.isArray(s.project_paths) && s.project_paths.length > 0) {
          setProjectPath(s.project_paths[0]);
        }
      } catch {
        // Browser mode: use stored preference or system preference
        const stored = localStorage.getItem("neocoder-theme");
        if (stored && Object.values(SLUG_TO_BACKEND).length > 0) {
          const t = stored as ThemeSlug;
          setTheme(t);
          document.documentElement.setAttribute("data-theme", t);
        } else if (window.matchMedia?.("(prefers-color-scheme: light)").matches) {
          setTheme("light");
          document.documentElement.setAttribute("data-theme", "light");
        }
        if (localStorage.getItem("neocoder-keybindings") === "vim") setKeybindings("vim");
      }
    }
    void loadTheme().finally(() => setSettingsReady(true));
  }, []);

  // ── Local model (Ollama) health polling ────────────────────────
  // Polls check_local_model while settings.local_model.enabled is on,
  // surfaces the result in the status bar (auto-degrades to remote when offline).
  useEffect(() => {
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | null = null;

    async function poll() {
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        const s = await invoke<any>("get_settings");
        const enabled = !!s?.local_model?.enabled;
        if (!enabled) {
          setLocalModelRunning(null);
        } else {
          const health = await checkLocalModel();
          if (!cancelled) setLocalModelRunning(health ? health.running : null);
        }
      } catch {
        // Not in Tauri environment
        setLocalModelRunning(null);
      } finally {
        if (!cancelled) timer = setTimeout(poll, 10_000);
      }
    }
    poll();
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
  }, []);

  const toggleTheme = useCallback(() => {
    setTheme((prev) => {
      const next: ThemeSlug = prev === "dark" ? "light" : "dark";
      document.documentElement.setAttribute("data-theme", next);
      localStorage.setItem("neocoder-theme", next);
      // Also save to backend
      try {
        import("@tauri-apps/api/core").then(({ invoke }) => {
          invoke("get_settings").then((s: any) => {
            invoke("update_settings", { settings: { ...s, theme: SLUG_TO_BACKEND[next] } });
          });
        });
      } catch {}
      return next;
    });
  }, []);

  /** Apply a full theme (used by future command palette / status bar actions). */
  void 0;

  // ── Side panel drag-to-resize ───────────────────────────────────
  const startPanelResize = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    const startX = e.clientX;
    const startW = panelWidthRef.current;
    setResizingPanel(true);
    const onMove = (ev: MouseEvent) => {
      // Panel sits on the right edge: dragging left widens it
      const w = Math.min(700, Math.max(300, startW - (ev.clientX - startX)));
      panelWidthRef.current = w;
      setPanelWidth(w);
    };
    const onUp = () => {
      setResizingPanel(false);
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      localStorage.setItem("neocoder-panel-width", String(panelWidthRef.current));
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  }, []);

  // ── Terminal drag-to-resize ─────────────────────────────────────
  const startTerminalResize = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    const startY = e.clientY;
    const startH = terminalHeightRef.current;
    setResizingTerminal(true);
    const onMove = (ev: MouseEvent) => {
      const h = Math.min(600, Math.max(100, startH + (ev.clientY - startY)));
      terminalHeightRef.current = h;
      setTerminalHeight(h);
    };
    const onUp = () => {
      setResizingTerminal(false);
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      localStorage.setItem("neocoder-terminal-height", String(terminalHeightRef.current));
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  }, []);

  // ── Completion trigger (debounced) ──────────────────────────────
  const completionTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastCompletionPosRef = useRef<{ line: number; col: number } | null>(null);

  const handleCursorMove = useCallback((line: number, col: number) => {
    // Skip if position hasn't changed meaningfully (same line)
    if (lastCompletionPosRef.current?.line === line && lastCompletionPosRef.current?.col === col) {
      return;
    }
    lastCompletionPosRef.current = { line, col };

    // Clear pending timer
    if (completionTimerRef.current) {
      clearTimeout(completionTimerRef.current);
    }

    // Debounce: wait 400ms after last cursor movement before requesting
    completionTimerRef.current = setTimeout(async () => {
      const editor = (window as any).__neocoder_editor;
      if (!editor?.getContext) return;

      try {
        const ctx = editor.getContext();
        if (!ctx.prefix || ctx.prefix.length < 2) return; // Need at least some context

        const filePath = editor.getFilePath?.() || activeFile || "";
        const lang = detectLanguage(filePath);

        const result = await requestCompletion({
          file_path: filePath,
          language: lang,
          prefix: ctx.prefix,
          suffix: ctx.suffix,
          cursor_line: ctx.line,
          cursor_column: ctx.col,
        });

        if (result) {
          setCompletionId(result.id);
          setCandidatesCount(result.candidates_count || 1);
          setCandidateIndex(0);
        }
      } catch {
        // Completion failed silently - no ghost text needed
      }
    }, 400);
  }, [activeFile]);

  const confirmDiscard = useCallback((filter: (f: OpenFile) => boolean = () => true) => {
    const dirty = openFiles.filter(f => filter(f) && f.content !== f.saved);
    return !dirty.length || window.confirm("放弃以下文件的未保存修改？\n" + dirty.map(f => f.name).join("\n"));
  }, [openFiles]);

  const refreshOpenFile = useCallback(async (path: string) => {
    const folder = Object.keys(tabs).find(k => tabs[k].some(f => f.path === path));
    if (folder === undefined) return;
    const { invoke } = await import("@tauri-apps/api/core");
    const content = await invoke<string>("read_file", { path });
    setTabs(prev => ({ ...prev, [folder]: (prev[folder] || []).map(f => f.path === path && f.content === f.saved && f.content !== content
      ? { ...f, content, saved: content, revision: (f.revision || 0) + 1 } : f) }));
  }, [tabs]);

  const jump=useRef<{path:string;line:number}|null>(null);
  const finishJump=useCallback(()=>{
    const editor=(window as any).__neocoder_editor;
    if(jump.current && editor?.getFilePath?.()===jump.current.path){
      const {line}=jump.current;
      jump.current=null;
      editor.goToLine(line);
    }
  },[]);
  useEffect(()=>{
    window.addEventListener("neocoder-editor-ready",finishJump);
    return ()=>window.removeEventListener("neocoder-editor-ready",finishJump);
  },[finishJump]);
  const handleFileSelect = useCallback(async (path: string, line?: number) => {
    const name = path.split(/[\\/]/).pop() || path;
    const existing = openFiles.find(f => f.path === path);
    try {
      if (existing) {
        if (existing.content === existing.saved) await refreshOpenFile(path);
      } else {
        const { invoke } = await import("@tauri-apps/api/core");
        const content = "__TAURI_INTERNALS__" in window
          ? await invoke<string>("read_file", { path }) : "// " + name;
        setOpenFiles(prev => prev.some(f => f.path === path) ? prev : [...prev, { path, name, content, saved: content }]);
      }
      setActiveFile(path);
      jump.current=line?{path,line}:null;
      if(line)requestAnimationFrame(finishJump);
    } catch (err) {
      window.alert("打开文件失败：" + String(err));
    }
  }, [openFiles, refreshOpenFile, root]);

  const handleOpenProject = useCallback(async () => {
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const { open } = await import("@tauri-apps/plugin-dialog");
      const selected = await open({ directory: true, title: "Select Project" });
      if (selected) {
        const ws = await openProject(selected);
        if (ws) {
          setActiveWorkspace(ws);
          setWorkspaces((prev) => {
            const rest = prev.filter((w) => w.id !== ws.id);
            return [ws, ...rest];
          });
          setProjectPath(ws.path);
        }
      }
    } catch {
      // Fallback for browser
      const path = prompt("Enter project path:", projectPath || "d:\\workspace\\NeoCoder");
      if (path) {
        setProjectPath(path);
      }
    }
    if (window.innerWidth < 840) setRail(false);
    setShowWorkspacePicker(false);
  }, [project, projectPath, confirmDiscard]);

  /** Switch to a registered workspace (swaps watcher / index / skills). */
  const handleActivateWorkspace = useCallback(async (ws: Workspace) => {
    if (window.innerWidth < 840) setRail(false);
    if (ws.path === project) { setShowWorkspacePicker(false); return true; }
    const result = await activateWorkspace(ws.id);
    if (result) {
      setActiveWorkspace(result);
      setWorkspaces((prev) => {
        const rest = prev.filter((w) => w.id !== result.id);
        return [result, ...rest];
      });
      setProjectPath(result.path);
    }
    setShowWorkspacePicker(false);
    return !!result;
  }, [project, projectPath, confirmDiscard]);

  const handleRemoveWorkspace = useCallback(async (id: string) => {
    if (activeWorkspace?.id === id && !confirmDiscard()) return;
    const ok = await removeWorkspace(id);
    if (ok) {
      setWorkspaces((prev) => {
        const rest = prev.filter((w) => w.id !== id);
        if (activeWorkspace?.id === id) {
          const next = rest[0] ?? null;
          setActiveWorkspace(next);
          setProjectPath(next?.path ?? null);
        }
        return rest;
      });
    }
  }, [activeWorkspace, running, confirmDiscard]);

  const handleRenameWorkspace = useCallback(async (id: string, name: string) => {
    const ok = await renameWorkspace(id, name);
    if (ok) {
      setWorkspaces((prev) =>
        prev.map((w) => (w.id === id ? { ...w, name } : w))
      );
      setActiveWorkspace((prev) => (prev?.id === id ? { ...prev, name } : prev));
    }
  }, []);

  const closeFile = useCallback((path: string) => {
    if (!confirmDiscard(f => f.path === path)) return;
    setOpenFiles((prev) => {
      const idx = prev.findIndex((f) => f.path === path);
      const updated = prev.filter((f) => f.path !== path);
      if (path === activeFile && updated.length > 0) {
        const newIdx = Math.min(idx, updated.length - 1);
        setActiveFile(updated[newIdx].path);
      } else if (path === activeFile) {
        setActiveFile(null);
      }
      return updated;
    });
  }, [activeFile, confirmDiscard, root]);

  // File content update
  const handleContentChange = useCallback((path: string, content: string) => {
    setOpenFiles((prev) =>
      prev.map((f) => (f.path === path ? { ...f, content } : f))
    );
  }, [root]);

  // Completion event handling (sent from backend via Tauri events)
  useEffect(() => {
    let unlisten: (() => void) | undefined;

    async function setup() {
      try {
        const { listen } = await import("@tauri-apps/api/event");
        unlisten = await listen<any>("completion-event", (event) => {
          const p = event.payload;
          if (p.token) {
            // Accumulate streamed tokens
            setCompletionText((prev) => (prev || "") + p.token);
            if (p.id) setCompletionId(p.id);
          } else if (p.full_text !== undefined) {
            setCompletionText(p.full_text);
          } else if (p.id && !p.token && p.full_text === undefined) {
            // Started event
            setCompletionId(p.id);
            setCompletionText(null);
          } else if (p.message) {
            // Error event
            console.error("Completion error:", p.message);
            setCompletionText(null);
            setCompletionId(null);
          }
        });
      } catch {
        // Not in Tauri environment
      }
    }

    setup();
    return () => { if (unlisten) unlisten(); };
  }, []);

  // Accept completion: insert text into editor
  const handleAcceptCompletion = useCallback(() => {
    if (completionText) {
      const editor = (window as any).__neocoder_editor;
      if (editor?.insertCompletion) {
        editor.insertCompletion(completionText);
      }
      setCompletionText(null);
      setCompletionId(null);
    }
  }, [completionText]);

  // Accept only the first line of the completion (line-level acceptance, Ctrl/Cmd+Right).
  // The trailing newline is kept so the cursor lands at the start of the next line,
  // matching the classic Copilot-style "accept current line" behaviour.
  const handleAcceptCompletionLine = useCallback(() => {
    if (!completionText) return;
    const editor = (window as any).__neocoder_editor;
    const newlineIdx = completionText.indexOf("\n");
    const lineText = newlineIdx === -1 ? completionText : completionText.slice(0, newlineIdx + 1);
    if (editor?.insertCompletion) {
      editor.insertCompletion(lineText);
    }
    setCompletionText(null);
    setCompletionId(null);
  }, [completionText]);

  // Dismiss completion
  const handleDismissCompletion = useCallback(() => {
    setCompletionText(null);
    setCompletionId(null);
    setCandidateIndex(0);
    setCandidatesCount(0);
  }, []);

  // Cycle completion candidates (Alt+])
  const handleCycleCompletion = useCallback(async () => {
    if (!completionId || candidatesCount <= 1) return;
    const nextText = await cycleCompletion(completionId, 1);
    if (nextText) {
      setCompletionText(nextText);
      setCandidateIndex((prev) => (prev + 1) % candidatesCount);
    }
  }, [completionId, candidatesCount]);

  // Cancel completion (also calls backend)
  const handleCancelCompletion = useCallback(async () => {
    setCompletionText(null);
    setCompletionId(null);
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      await invoke("cancel_completion");
    } catch {
      // Not in Tauri
    }
  }, []);

  // Outline handlers
  const handleToggleOutline = useCallback(async () => {
    const willShow = !showOutline;
    setShowOutline(willShow);
    if (willShow && activeFile) {
      setOutlineLoading(true);
      const lang = detectLanguage(activeFile);
      const symbols = await getLspSymbols(lang, activeFile);
      setOutlineSymbols(symbols);
      setOutlineLoading(false);
    } else if (!willShow) {
      setOutlineSymbols([]);
    }
  }, [showOutline, activeFile]);

  const handleGotoSymbol = useCallback((line: number) => {
    const editor = (window as any).__neocoder_editor;
    if (editor?.goToLine) {
      editor.goToLine(line);
    }
  }, []);

  const handleFind = useCallback(() => {
    const editor = (window as any).__neocoder_editor;
    if (editor?.openFind) {
      editor.openFind();
    }
  }, []);

  // Fetch outline when active file changes (if panel is open)
  useEffect(() => {
    if (showOutline && activeFile) {
      setOutlineLoading(true);
      const lang = detectLanguage(activeFile);
      getLspSymbols(lang, activeFile).then((symbols) => {
        setOutlineSymbols(symbols);
        setOutlineLoading(false);
      });
    }
  }, [activeFile]);

  const handleSearchSelect = useCallback((path: string, line?: number) => {
    handleFileSelect(path, line);
    selectView("editor");
  }, [handleFileSelect]);

  const handleTabContextMenu = useCallback(
    (e: React.MouseEvent, path: string) => {
      e.preventDefault();
      setContextMenu({ x: e.clientX, y: e.clientY, filePath: path });
    },
    []
  );

  const closeOtherTabs = useCallback((path: string) => {
    if (!confirmDiscard(f => f.path !== path)) return;
    setOpenFiles(prev => prev.filter(f => f.path === path));
    setActiveFile(path);
  }, [confirmDiscard]);

  const closeAllTabs = useCallback(() => {
    if (!confirmDiscard()) return;
    setOpenFiles([]);
    setActiveFile(null);
  }, [confirmDiscard]);

  const copyFilePath = useCallback((path: string) => {
    navigator.clipboard.writeText(path);
  }, []);

  const currentFile = openFiles.find((f) => f.path === activeFile);

  // ── Save current file ───────────────────────────────────────────
  const handleSaveFile = useCallback(async () => {
    if (!currentFile || !activeFile) return;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      await invoke("write_file", { path: activeFile, content: currentFile.content });

      setOpenFiles(prev => prev.map(f => f.path === activeFile ? { ...f, saved: currentFile.content } : f));
    } catch (err) {
      window.alert("保存失败：" + String(err));
      return;
    }
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      if(project && scope.id)signal({trigger:"save",sessionId:scope.id,project,detail:activeFile || ""});
      // Check if auto-review on save is enabled
      if (projectPath) {
        const settings = await invoke<any>("get_settings");
        if(settings?.auto_review_on_save && scope.id && project)onSaved({sessionId:scope.id,project});
      }
    } catch {
      console.warn("无法读取自动审查配置");
    }
  }, [currentFile, activeFile, projectPath, project, scope.id]);

  // ── Global Keyboard Shortcuts ───────────────────────────────────
  useEffect(() => {
    function handleKeyDown(e: KeyboardEvent) {
      if (document.querySelector("dialog[open]")) return;
      const mod = e.ctrlKey || e.metaKey;

      // Ctrl+S / Cmd+S: Save file
      if (editing && mod && e.key === "s") {
        e.preventDefault();
        handleSaveFile();
        return;
      }

      // Ctrl+W / Cmd+W: Close current tab
      if (editing && mod && e.key === "w" && activeFile) {
        e.preventDefault();
        closeFile(activeFile);
        return;
      }

      // Ctrl+B / Cmd+B: Toggle explorer
      if (mod && e.key === "b") {
        e.preventDefault();
        if (editing) setShowExplorer((prev) => !prev);
        else setRail(v => !v);
        return;
      }

      // Ctrl+Shift+F / Cmd+Shift+F: Open search
      if (mod && e.shiftKey && e.key === "F") {
        e.preventDefault();
        if (projectPath) setActiveView("search");
        else handleOpenProject();
        return;
      }

      // Escape: Dismiss completion, close side panel
      if (e.key === "Escape") {
        if (completionText || completionId) {
          handleDismissCompletion();
          return;
        }
        if (toolsOpen || activeView === "review") {
          selectView(editing ? "editor" : "chat");
          return;
        }
      }

      // Ctrl+\: Toggle chat panel
      if (mod && e.key === "\\") {
        e.preventDefault();
        if (editing) { setActiveView("editor"); setDock(v => !v); }
        else selectView("editor");
        return;
      }

      // Ctrl+,: Open settings
      if (mod && e.key === ",") {
        e.preventDefault();
        setActiveView("settings");
        return;
      }

      // Ctrl+`: Toggle terminal panel
      if (mod && e.key === "`") {
        e.preventDefault();
        setShowTerminal((prev) => !prev);
        return;
      }
    }

    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [activeFile, currentFile, completionText, completionId, activeView, handleSaveFile, handleDismissCompletion, closeFile, showTerminal, editing, projectPath, running]);

  return (
    <div className={`app-container studio ${editing ? "editing" : "working"}`}>
      <header className="workspace-bar">
        <button aria-label="切换任务栏" title="项目与任务" onClick={() => setRail(v => !v)}><PanelLeft size={17}/></button>
        <strong>NeoCoder</strong>
        <button className="project-link" title={projectPath || "打开项目"} onClick={() => projectPath ? setShowWorkspacePicker(true) : handleOpenProject()}>
          <FolderOpen size={15}/>{activeWorkspace?.name || projectPath?.split(/[\\/]/).pop() || "打开项目"}
        </button>
        <span className="thread-title">{taskTitle}</span>
        {running > 0 && <button className="live" onClick={() => setRail(true)}>{running} 个任务运行中{waiting ? " · " + waiting + " 待确认" : ""}</button>}
        <button title={editing ? "任务" : "编辑器"} onClick={() => selectView(editing ? "chat" : "editor")}>
          {editing ? <MessagesSquare size={16}/> : <Code2 size={16}/>}<span>{editing ? "任务" : "编辑器"}</span>
        </button>
        {editing && <button title="侧边对话" aria-pressed={dock && !toolsOpen} onClick={() => { setDock(!dock); setActiveView("editor"); }}><PanelRight size={16}/></button>}
        <button title="任务中心" aria-label="任务中心" onClick={()=>setQueueOpen(true)}><ListChecks size={16}/><span>任务中心</span></button>
        <WatchCenter/>
        <button title="开发预览与调试" aria-pressed={activeView==="preview"} onClick={()=>toggleTool("preview")}><MonitorPlay size={16}/><span>预览</span></button>
        <button title="终端" aria-pressed={showTerminal} onClick={() => setShowTerminal(v => !v)}><SquareTerminal size={16}/></button>
        {project && scope.id && <button title="任务变更与分支合并" onClick={() => setDeliveryOpen(true)}><GitMerge size={16}/><span>变更{reports[scope.id] && (" · "+auditLabel(reports[scope.id]))}</span></button>}
        <button title="代码审查" aria-pressed={activeView === "review"} onClick={() => toggleTool("review")}><FileDiff size={16}/><span>审查</span>{changeCount || ""}</button>
      </header>
      <div className="app-body">
        {rail && <button className="rail-scrim" aria-label="关闭任务栏" onClick={() => setRail(false)}/>}
        {settingsReady && <TaskWorkspace projectPath={project}
          queueOpen={queueOpen} onQueue={setQueueOpen}
          deliveryOpen={deliveryOpen} closeDelivery={() => setDeliveryOpen(false)}
          onDelivered={() => {
            for (const folder of new Set([project || "", root])) {
              for (const file of tabs[folder] || []) void refreshOpenFile(file.path).catch(() => {});
            }
          }}
          onScope={(id, tree) => { setDeliveryOpen(false); setScope({ id, tree }); setContextMenu(null); setSplitMode("none"); setShowOutline(false); }}
          onDispose={id => {
            if (id === scope.id) setShowTerminal(false);
            setTerminals(prev => { const next = { ...prev }; delete next[id]; return next; });
          }}
          canRelease={(path, silent) => {
            if (tabs[path]?.some(f => f.content !== f.saved)) { if (!silent) alert("工作树有未保存修改，请先保存。"); return false; }
            return true;
          }} workspaces={workspaces} rail={rail}
          onWorkspace={handleActivateWorkspace} onOpen={handleOpenProject}
          onManage={() => { if (window.innerWidth < 840) setRail(false); setShowWorkspacePicker(true); }}
          onChat={() => selectView("chat")} onRunning={(count, awaiting) => { setRunning(count); setWaiting(awaiting); }} onTitle={setTaskTitle}
          onSettings={() => toggleTool("settings")} onSearch={() => toggleTool("search")}
          onReview={() => toggleTool("review")} onCount={setChangeCount}
          reviewOpen={activeView === "review"} onTimeline={() => toggleTool("timeline")}
          onCheckpoints={() => toggleTool("checkpoints")}
          onRefresh={refreshOpenFile}
          onFile={(path,line) => { selectView("editor"); handleFileSelect(path,line); }}
          visible={!editing || (dock && !toolsOpen && activeView !== "review")}
          docked={editing} panelWidth={panelWidth} onResize={startPanelResize}
        />}
        {/* File Explorer */}
        {editing && showExplorer && projectPath && (
          <div className="explorer-panel">
            <Suspense fallback={loadingTool}><FileExplorer key={root}
              projectPath={projectPath}
              onFileSelect={handleFileSelect}
              onClose={() => setShowExplorer(false)}
            /></Suspense>
          </div>
        )}

        {/* Main Editor Area */}
        <div className="editor-area" style={{ display: editing ? "flex" : "none" }}>
          <div className="editor-header">
            <div className="editor-header-left">
              <button
                className="editor-toolbar-btn"
                onClick={() => setShowExplorer(!showExplorer)}
                title="Toggle Explorer"
              >
                <PanelLeft size={15} />
              </button>
              {completionId && (
                <button
                  className="editor-toolbar-btn cancel-completion-btn"
                  onClick={handleCancelCompletion}
                  title="Cancel completion"
                >
                  <Square size={11} /> Cancel
                </button>
              )}
            </div>
            <div className="editor-tabs">
              {openFiles.map((file) => (
                <div
                  key={file.path}
                  className={`tab ${file.path === activeFile ? "active" : ""}`}
                  onClick={() => setActiveFile(file.path)}
                  onMouseDown={(e) => {
                    // Middle-click closes the tab
                    if (e.button === 1) {
                      e.preventDefault();
                      closeFile(file.path);
                    }
                  }}
                  onContextMenu={(e) => handleTabContextMenu(e, file.path)}
                >
                  <span className="tab-icon">{getFileIcon(file.name)}</span>
                  <span className="tab-name">{file.name}{file.content !== file.saved && " ●"}</span>
                  <button
                    className="tab-close"
                    onClick={(e) => {
                      e.stopPropagation();
                      closeFile(file.path);
                    }}
                  >
                    ✕
                  </button>
                </div>
              ))}
            </div>
            <div className="editor-header-right">
              {currentFile && (
                <>
                  <button
                    className="editor-toolbar-btn"
                    onClick={handleFind}
                    title="Find in File (Ctrl+F)"
                  >
                    <Search size={15} />
                  </button>
                  <button
                    className={`editor-toolbar-btn ${showOutline ? "active" : ""}`}
                    onClick={handleToggleOutline}
                    title="Toggle Outline"
                  >
                    <ListTree size={15} />
                  </button>
                </>
              )}
            </div>
          </div>

          <div className="editor-content">
            {!projectPath ? (
              <div className="welcome-screen">
                <div className="welcome-logo">NeoCoder</div>
                <p className="welcome-subtitle">Your AI Coding Assistant</p>
                <p className="welcome-desc">
                  Open a project to start coding with AI-powered assistance
                </p>
                <div className="welcome-actions">
                  <button className="btn-primary" onClick={handleOpenProject}>
                    Open Project
                  </button>
                </div>
                <div className="welcome-features">
                  <div className="feature-card">
                    <span className="feature-icon"><MessageSquare size={18} /></span>
                    <span>AI Chat</span>
                  </div>
                  <div className="feature-card">
                    <span className="feature-icon"><Sparkles size={18} /></span>
                    <span>Code Completion</span>
                  </div>
                  <div className="feature-card">
                    <span className="feature-icon"><Search size={18} /></span>
                    <span>Codebase Search</span>
                  </div>
                  <div className="feature-card">
                    <span className="feature-icon"><BookOpen size={18} /></span>
                    <span>Smart Context</span>
                  </div>
                </div>
              </div>
            ) : currentFile ? (
              <div className={`code-view ${splitMode === "horizontal" && splitFile ? "code-view-split" : ""}`}>
                <div className="code-view-header">
                  <span className="code-view-path">{currentFile.path}</span>
                  <button
                    className={`editor-toolbar-btn code-view-split-btn ${splitMode === "horizontal" ? "active" : ""}`}
                    onClick={() => {
                      if (splitMode === "horizontal") {
                        setSplitMode("none");
                        setSplitFile(null);
                      } else {
                        // Split with the next-open file, or the same file for a two-pane view
                        const nextFile = openFiles.find((f) => f.path !== currentFile.path);
                        setSplitFile(nextFile?.path ?? currentFile.path);
                        setSplitMode("horizontal");
                      }
                    }}
                    title={splitMode === "horizontal" ? "Close split" : "Split right"}
                  >
                    ▥
                  </button>
                </div>
                <div className="code-view-body">
                  <div className="code-view-editor">
                    <Suspense fallback={loadingTool}><CodeEditor
                      key={currentFile.path + ":" + (currentFile.revision ?? 0)}
                      content={currentFile.content}
                      filePath={currentFile.path}
                      projectPath={projectPath}
                      onContentChange={(content) => handleContentChange(currentFile.path, content)}
                      onCursorMove={handleCursorMove}
                      completionText={completionText}
                      onAcceptCompletion={handleAcceptCompletion}
                      onAcceptLineCompletion={handleAcceptCompletionLine}
                      onDismissCompletion={handleDismissCompletion}
                      onCycleCompletion={handleCycleCompletion}
                      candidateInfo={candidatesCount > 1 ? { index: candidateIndex, total: candidatesCount } : null}
                      keybindings={keybindings}
                    /></Suspense>
                  </div>
                  {splitMode === "horizontal" && splitFile && (() => {
                    const splitCurrent = openFiles.find((f) => f.path === splitFile);
                    if (!splitCurrent) return null;
                    return (
                      <div className="code-view-split-pane">
                        <div className="code-view-header">
                          <span className="code-view-path">{splitCurrent.path}</span>
                          <select
                            className="code-view-split-picker"
                            value={splitCurrent.path}
                            onChange={(e) => setSplitFile(e.target.value)}
                            title="Pick file in right pane"
                          >
                            {openFiles.map((f) => (
                              <option key={f.path} value={f.path}>{f.name}</option>
                            ))}
                          </select>
                        </div>
                        <div className="code-view-editor">
                          <Suspense fallback={loadingTool}><CodeEditor
                            key={splitCurrent.path + ":" + (splitCurrent.revision ?? 0)}
                            content={splitCurrent.content}
                            filePath={splitCurrent.path}
                            projectPath={projectPath}
                            onContentChange={(content) => handleContentChange(splitCurrent.path, content)}
                            keybindings={keybindings}
                          /></Suspense>
                        </div>
                      </div>
                    );
                  })()}
                  {showOutline && (
                    <div className="outline-panel">
                      <div className="outline-header">
                        <span>📑 Outline</span>
                        <button
                          className="outline-close"
                          onClick={() => setShowOutline(false)}
                        >
                          ✕
                        </button>
                      </div>
                      <div className="outline-list">
                        {outlineLoading ? (
                          <div className="outline-loading">Loading...</div>
                        ) : outlineSymbols.length === 0 ? (
                          <div className="outline-empty">No symbols found</div>
                        ) : (
                          outlineSymbols.map((sym, idx) => (
                            <div
                              key={`${sym.name}-${idx}`}
                              className="outline-item"
                              onClick={() => handleGotoSymbol(sym.start_line)}
                              title={sym.detail || sym.name}
                            >
                              <span className="outline-icon">
                                {getSymbolIcon(sym.kind)}
                              </span>
                              <span className="outline-name">{sym.name}</span>
                              <span className="outline-line">
                                L{sym.start_line}
                              </span>
                            </div>
                          ))
                        )}
                      </div>
                    </div>
                  )}
                </div>
              </div>
            ) : (
              <div className="editor-placeholder">
                <p>Select a file from the explorer to start editing</p>
                <p className="hint">
                  Code completion is active. Open a file to see suggestions.
                </p>
              </div>
            )}
          </div>
        </div>

        {/* Side Panel (Chat / Settings / Search) — kept mounted so the
            width transition animates the open/close; content renders only when open */}
        <div
          className={`side-panel ${toolsOpen ? "side-panel-open" : ""} ${resizingPanel ? "side-panel-resizing" : ""}`}
          style={{ width: toolsOpen ? panelWidth : 0 }}
        >
          {toolsOpen && (
            <div className="side-panel-resizer" onMouseDown={startPanelResize} title="Drag to resize" />
          )}
          {toolsOpen && <button className="tool-close" title="关闭工具" onClick={() => selectView(editing ? "editor" : "chat")}><X size={16}/></button>}
          <ToolView active={activeView === "settings"}>
            <Settings project={root}/>
          </ToolView>
          <ToolView active={activeView === "cloud"}>
            <CloudAgentPanel active={activeView==="cloud"} project={project} sessionId={scope.id}
              dirty={Object.values(tabs).some(group=>group.some(file=>file.content!==file.saved))}
              refresh={()=>{for(const file of tabs[project || ""] || [])void refreshOpenFile(file.path).catch(()=>{});}}/>
          </ToolView>
          {projectPath && <ToolView active={activeView === "checkpoints"} release>
              <CheckpointPanel key={scope.id} sessionId={scope.id} projectPath={projectPath} />
            </ToolView>}
          <ToolView active={activeView === "timeline"} release>
            <AgentTimelinePanel sessionId={scope.id} />
          </ToolView>
          {projectPath && <ToolView active={activeView === "search"}>
              <SearchPanel key={root}
                projectPath={projectPath}
                onFileSelect={handleSearchSelect}
              />
            </ToolView>}
          {projectPath && <ToolView active={activeView === "graph"} release>
              <DependencyGraph
                projectPath={projectPath}
                onFileSelect={(label) => {
                  // Try to find and open the file by label
                  const file = openFiles.find((f) => f.name === label);
                  if (file) {
                    setActiveFile(file.path);
                    selectView("editor");
                  }
                }}
              />
            </ToolView>}
          <ToolView key={JSON.stringify([scope.id,root])} active={activeView === "preview"}>
            <PreviewPanel project={root} session={scope.id} active={activeView==="preview"}
              chat={()=>selectView("chat")} openFile={(path,line)=>{
                setEditing(true);
                void handleFileSelect(path,line);
              }}/>
          </ToolView>
          <ToolView active={activeView === "memory"}>
            <MemoryPanel />
          </ToolView>
          <ToolView active={activeView === "insights"}>
            <InsightsPanel />
          </ToolView>
          <ToolView active={activeView === "eval"}>
            <EvalPanel />
          </ToolView>
          <ToolView active={activeView === "lessons"}>
            <FailureLessonsPanel />
          </ToolView>
        </div>
      </div>

      {/* Terminal Panel */}
      <div
        className={`terminal-wrapper ${showTerminal ? "terminal-open" : ""} ${resizingTerminal ? "terminal-resizing" : ""}`}
        style={showTerminal ? { height: terminalHeight } : undefined}
      >
        {showTerminal && (
          <div className="terminal-resizer" onMouseDown={startTerminalResize} title="Drag to resize" />
        )}
        {Object.entries(terminals).map(([id, path]) =>
          <div key={id + path} style={{ display: scope.id === id ? "flex" : "none", width: "100%", height: "100%" }}>
            <Suspense fallback={loadingTool}><TerminalPanel sessionId={id} projectPath={path}/></Suspense>
          </div>)}
      </div>

      {/* Status Bar */}
      <StatusBar
        llmConnected={llmConnected}
        localModelRunning={localModelRunning}
        projectPath={projectPath || ""}
        fileCount={openFiles.length}
        activeView={activeView}
        theme={theme}
        onToggleTheme={toggleTheme}
        onWorkspaceClick={() => setShowWorkspacePicker((v) => !v)}
        onChatClick={() =>
          selectView("chat")
        }
        onSettingsClick={() =>
          toggleTool("settings")
        }
        onSearchClick={() =>
          toggleTool("search")
        }
        onCloudClick={() =>
          toggleTool("cloud")
        }
        onGraphClick={() =>
          toggleTool("graph")
        }
        onMemoryClick={() =>
          toggleTool("memory")
        }
        onInsightsClick={() =>
          toggleTool("insights")
        }
        onCheckpointsClick={() =>
          toggleTool("checkpoints")
        }
        onTimelineClick={() =>
          toggleTool("timeline")
        }
        onEvalClick={() =>
          toggleTool("eval")
        }
        onLessonsClick={() =>
          toggleTool("lessons")
        }
        onExplorerClick={() => { if (!editing) selectView("editor"); setShowExplorer(!editing || !showExplorer); }}
      />

      {/* Workspace Picker (anchored above the status bar) */}
      {showWorkspacePicker && (
        <Suspense fallback={loadingTool}><WorkspacePicker
          workspaces={workspaces}
          active={activeWorkspace}
          onSelect={handleActivateWorkspace}
          onOpenProject={handleOpenProject}
          onRename={handleRenameWorkspace}
          onRemove={handleRemoveWorkspace}
          onClose={() => setShowWorkspacePicker(false)}
        /></Suspense>
      )}

      {/* Tab Context Menu */}
      {contextMenu && (
        <ContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          onClose={() => setContextMenu(null)}
          items={[
            {
              label: "Close",
              icon: "✕",
              shortcut: "Ctrl+W",
              action: () => closeFile(contextMenu.filePath),
            },
            {
              label: "Close Others",
              icon: "⊟",
              action: () => closeOtherTabs(contextMenu.filePath),
            },
            {
              label: "Close All",
              icon: "⊠",
              action: closeAllTabs,
            },
            {
              label: "Copy Path",
              icon: "📋",
              action: () => copyFilePath(contextMenu.filePath),
            },
          ]}
        />
      )}
    </div>
  );
}

function getFileIcon(name: string) {
  const ext = name.split(".").pop()?.toLowerCase();
  switch (ext) {
    case "rs": return <Braces size={14} color="#e0654f" />;
    case "ts":
    case "tsx": return <FileCode2 size={14} color="#2f74c0" />;
    case "js":
    case "jsx": return <FileCode2 size={14} color="#c9b116" />;
    case "py": return <FileCode size={14} color="#4f8cc9" />;
    case "go": return <FileCode2 size={14} color="#00ADD8" />;
    case "java": return <Coffee size={14} color="#b07219" />;
    case "css":
    case "scss": return <Palette size={14} color="#563d7c" />;
    case "json": return <FileJson size={14} color="#c9b116" />;
    case "toml": return <FileCog size={14} color="#8a8aaa" />;
    case "md": return <FileText size={14} color="#6c7086" />;
    case "yml":
    case "yaml": return <FileType size={14} color="#8a8aaa" />;
    case "html": return <Globe size={14} color="#e34c26" />;
    case "sql": return <Database size={14} color="#6c7086" />;
    default: return <File size={14} color="#8a8aaa" />;
  }
}

function getSymbolIcon(kind: string) {
  const k = kind.toLowerCase();
  if (k.includes("function") || k.includes("method")) return <Wrench size={13} />;
  if (k.includes("class")) return <Landmark size={13} />;
  if (k.includes("interface")) return <Shapes size={13} />;
  if (k.includes("struct")) return <Box size={13} />;
  if (k.includes("enum")) return <Layers size={13} />;
  if (k.includes("variable") || k.includes("const") || k.includes("field")) return <MapPin size={13} />;
  if (k.includes("module") || k.includes("namespace")) return <Folder size={13} />;
  if (k.includes("type")) return <Tag size={13} />;
  if (k.includes("macro")) return <Zap size={13} />;
  if (k.includes("trait")) return <Target size={13} />;
  return <Circle size={13} />;
}

function detectLanguage(filePath: string): string {
  const ext = filePath.split(".").pop()?.toLowerCase();
  switch (ext) {
    case "rs": return "rust";
    case "ts":
    case "tsx": return "typescript";
    case "js":
    case "jsx": return "javascript";
    case "py": return "python";
    case "go": return "go";
    case "java": return "java";
    case "html": return "html";
    case "css":
    case "scss":
    case "less": return "css";
    case "json": return "json";
    case "md":
    case "markdown": return "markdown";
    case "sql": return "sql";
    case "sh":
    case "bash": return "bash";
    default: return "plaintext";
  }
}

export default App;
