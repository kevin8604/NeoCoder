import { auditLabel, audits, listenAudits } from "./auditStore";
import { useState, useSyncExternalStore } from "react";
import { busy, type TaskState, type TaskTree } from "./TaskWorkspace";
import { Archive, ArchiveRestore, GitBranch, FileClock, Folder, FolderPlus, ListTree, MessagesSquare, Pencil, Search, Settings2, SquarePen, Trash2, Ellipsis, LoaderCircle } from "lucide-react";
import type { SessionInfo, Workspace } from "../hooks/useTauri";

export interface StudioProps {
  projectPath?: string | null;
  workspaces: Workspace[];
  rail: boolean;
  onWorkspace: (workspace: Workspace) => Promise<boolean>;
  onOpen: () => void;
  onManage: () => void;
  onChat: () => void;
  onSettings: () => void;
  onSearch: () => void;
  onTimeline: () => void;
  onCheckpoints: () => void;
  onTitle: (title: string) => void;
  onCount: (count: number) => void;
  onRunning: (running: number, waiting: number) => void;
  onScope: (id: string, tree?: TaskTree) => void;
  onDispose: (id: string) => void;
  canRelease: (path: string, silent?: boolean) => boolean;
  deliveryOpen: boolean;
  queueOpen: boolean;
  onQueue: (visible:boolean) => void;
  closeDelivery: () => void;
  onDelivered: () => void;
  onReview: () => void;
  reviewOpen: boolean;
  visible: boolean;
  docked: boolean;
  panelWidth: number;
  onResize: React.MouseEventHandler;
  onFile: (path: string,line?:number) => void;
  onRefresh: (path: string) => Promise<void>;
}

interface RailProps extends StudioProps {
  sessions: SessionInfo[];
  current: string;
  states: Record<string, TaskState>;
  trees: Record<string, TaskTree>;
  pending: boolean;
  owners: Record<string, string>;
  onCreate: (isolated?: boolean) => void;
  onSelect: (id: string) => void;
  archive: Record<string,string>;
  onArchive: (id: string, title?: string) => void;
  onDelete: (id: string) => void;
  onRename: (id: string, title: string) => void;
}

export default function TaskRail(p: RailProps) {
  const reports=useSyncExternalStore(listenAudits,audits);
  const [query, setQuery] = useState("");
  const [renaming, rename] = useState("");
  const labels = { queued:"排队中",retry:"待重试",interrupted:"待恢复",budget:"待继续",idle: "", running: "运行中", waiting: "待确认", paused: "已暂停", done: "已完成", failed: "失败", cancelled: "已停止" };
  const matches = (text: string) => text.toLowerCase().includes(query.trim().toLowerCase());
  const rows = p.sessions.filter(s => !p.archive[s.id] && matches(s.title || s.id));
  const archived = Object.entries(p.archive).reverse().filter(([,title]) => matches(title));
  const assigned = (id: string) => id === p.current || (!!p.projectPath && p.owners[id] === p.projectPath);
  const unassigned = rows.filter(s => !assigned(s.id) && !p.workspaces.some(w => w.path === p.owners[s.id]));
  const renderRow = (s: SessionInfo) => (
    <div key={s.id} className={s.id === p.current ? "task-row selected" : "task-row"}>
      {renaming && renaming === s.id ?
        <form onSubmit={e => {
          e.preventDefault();
          const value = new FormData(e.currentTarget).get("title")?.toString().trim();
          if (value) p.onRename(s.id, value);
          rename("");
        }}>
          <input name="title" aria-label="任务名称" autoFocus defaultValue={s.title} onBlur={() => rename("")}
            onKeyDown={e => { if (e.key === "Escape") rename(""); }}/>
        </form> :
        <>
          <button className="row-label" disabled={p.pending} title={s.title || s.id} onClick={() => p.onSelect(s.id)}>
            {p.states[s.id]?.status === "running" ? <LoaderCircle size={14} className="spin"/> : p.trees[s.id] ? <GitBranch size={14}/> : <MessagesSquare size={14}/>}
            <span>{s.title || s.id.slice(0, 8)}</span>
            {p.states[s.id] && <small className={"thread-state " + p.states[s.id].status}>{reports[s.id] && ["done","idle"].includes(p.states[s.id].status) ? auditLabel(reports[s.id]) : labels[p.states[s.id].status]}</small>}
          </button>
          {s.id && !p.pending && !busy(p.states[s.id]) && <div className="row-actions">
            <button title="重命名" onClick={() => rename(s.id)}><Pencil size={13}/></button>
            <button title="归档任务，保留会话和工作树" onClick={() => p.onArchive(s.id, s.title || s.id)}><Archive size={13}/></button>
            <button disabled={!!p.trees[s.id]} title={p.trees[s.id] ? "先移除工作树，再删除会话" : "删除会话"} onClick={() => { if (confirm("删除此会话及其历史消息？")) p.onDelete(s.id); }}><Trash2 size={13}/></button>
          </div>}
        </>}
    </div>
  );
  return <aside className="task-rail">
    <button className="new-thread" disabled={p.pending} onClick={() => { setQuery(""); p.onCreate(); }}><SquarePen size={16}/>新建任务</button>
    {p.projectPath && <button disabled={p.pending} onClick={() => { setQuery(""); p.onCreate(true); }}
      title="从当前 HEAD 创建独立 Git 分支，不复制未提交修改"><GitBranch size={16}/>新建独立任务</button>}
    <button onClick={p.projectPath ? p.onSearch : p.onOpen} disabled={!p.projectPath && p.pending}><Search size={16}/>搜索代码</button>
    <button onClick={p.onTimeline}><ListTree size={16}/>执行时间线</button>
    <div className="rail-label">项目
      <button disabled={p.pending} title="打开项目" onClick={p.onOpen}><FolderPlus size={15}/></button>
      <button disabled={p.pending} title="管理工作区" onClick={p.onManage}><Ellipsis size={16}/></button>
    </div>
    <div className="project-scroll">
      {p.projectPath && <button className="current-project" disabled={p.pending} onClick={p.projectPath ? p.onManage : p.onOpen}>
        <Folder size={16}/><span>{p.workspaces.find(w => w.path === p.projectPath)?.name || p.projectPath?.split(/[\\/]/).pop() || "打开项目"}</span>
      </button>}
      {!p.projectPath && <button disabled={p.pending} onClick={p.onOpen}><Folder size={16}/>选择工作目录</button>}
      {(p.sessions.length > 0 || query) && <input type="search" aria-label="搜索任务" placeholder="搜索任务" value={query} onChange={e => setQuery(e.target.value)}/>}
      {rows.filter(s => assigned(s.id)).map(renderRow)}
      {p.workspaces.filter(w => w.path !== p.projectPath).map(w => (
        <div className="other-project" key={w.id}>
          <button disabled={p.pending} title={w.path} onClick={() => p.onWorkspace(w)}><Folder size={15}/><span>{w.name}</span></button>
          {rows.filter(s => s.id !== p.current && p.owners[s.id] === w.path).map(renderRow)}
        </div>
      ))}
      {unassigned.length > 0 && <details open={!!query || undefined}>
        <summary>其他历史会话</summary>
        {unassigned.map(renderRow)}
      </details>}
      {archived.length > 0 && <details open={!!query || undefined} className="archive-list">
        <summary>已归档 · {archived.length}</summary>
        {archived.map(([id,title]) => <button key={id} disabled={p.pending} title={"恢复任务 " + title}
          onClick={() => p.onArchive(id)}><ArchiveRestore size={14}/><span>{title}</span>恢复</button>)}
      </details>}
      {query && !rows.length && !archived.length && <small>没有匹配的任务</small>}
    </div>
    <button onClick={p.onSettings}><Settings2 size={16}/>设置</button>
    {p.projectPath && <button onClick={p.onCheckpoints}><FileClock size={16}/>检查点</button>}
  </aside>;
}
