import { rememberSession } from "./sessionRuntime";
import {startWorkflows} from "./workflowStore";
import type {Launch} from "./operations";
import { clearAudits, recheck, type Fix } from "./auditStore";
import { repairPrompt } from "./reviewLogic";
import TaskCenter from "./TaskCenter";
import { queue } from "./queueStore";
import { defaults, latestJob, pendingJob, type Job, type Options } from "./taskQueue";
import { stopSession } from "./remoteWatch";
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { AlertCircle, X } from "lucide-react";
import { deleteSession, getSessions, newSession, renameSessionTitle, type SessionInfo } from "../hooks/useTauri";
import DeliveryPanel from "./DeliveryPanel";
import ChatPanel from "./ChatPanel";
import TaskRail, { type StudioProps } from "./TaskRail";

export interface TaskTree {
  session_id: string;
  project: string;
  path: string;
  branch: string;
}

export interface TaskState {
  releasable?: boolean;
  status: "queued" | "retry" | "budget" | "interrupted" | "idle" | "running" | "waiting" | "paused" | "done" | "failed" | "cancelled";
  title: string;
  changes: number;
}

export function busy(task?: TaskState) {
  return !!task && ["running", "waiting", "paused", "queued", "retry"].includes(task.status);
}

interface Thread {
  id: string;
  project: string;
}

export interface ThreadProps extends StudioProps {
  sessionId: string;
  selected: boolean;
  tree?: TaskTree;
  onState: (id: string, state: TaskState) => void;
  onSelect: (id: string) => void;
  onNew: (isolated?: boolean) => void;
  onRelease: () => void;
  onRename: (id: string, title: string) => void;
  storedTitle?: string;
  sharedBusy: boolean;
  job?: Job;
  owner: string;
  options: Options;
  onScheduled: (id:string)=>void;
}

function storedMap(key: string): Record<string,string> {
  try { return JSON.parse(localStorage.getItem(key) || "{}") || {}; }
  catch { return {}; }
}

// A mounted thread owns its stream, approvals, draft, undo state and model overrides.
// Selecting another thread never replaces the state of an in-flight worker.
export default function TaskWorkspace(studio: StudioProps) {
  const project = studio.projectPath || "";
  const [threads, setThreads] = useState<Thread[]>([]);
  const [current, setCurrent] = useState("");
  const [recent, setRecent] = useState<string[]>([]);
  useEffect(() => {
    if (current) setRecent(prev => rememberSession(prev, current));
  }, [current]);
  const [reported, setStates] = useState<Record<string, TaskState>>({});
  const [owners, setOwners] = useState(() => storedMap("thread-projects"));
  const [archive, setArchive] = useState(() => storedMap("archived-tasks"));
  const [trees, setTrees] = useState<Record<string, TaskTree>>({});
  const [sessions, setSessions] = useState<SessionInfo[]>([]);
  const [attempt, setAttempt] = useState(0);
  const [ready, setReady] = useState(false);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const changing = useRef(false);
  const last = useRef(new Map<string,string>());
  const schedule=useSyncExternalStore(queue.subscribe,queue.snapshot);
  const [plans,setPlans]=useState<Record<string,Options>>({});
  const onScheduled=useCallback((id:string)=>setPlans(prev=>{const next={...prev};delete next[id];return next;}),[]);
  const states={...reported};
  const seen=new Set<string>();
  for(const job of schedule.jobs) {
    if(seen.has(job.session)) continue;
    seen.add(job.session);
    const state=states[job.session];
    states[job.session]={title:state?.title || job.title, changes:state?.changes || 0,
      status:job.phase==="running" && (state?.status==="waiting" || state?.status==="paused") ? state.status : job.phase};
  }
  const active = states[current];
  const selected = threads.find(t => t.id === current);
  const running = schedule.jobs.filter(j=>j.phase==="running").length;
  const waiting = Object.values(states).filter(s => s.status === "waiting").length;
  const report = useCallback((id: string, state: TaskState) => {
    setStates(prev => ({ ...prev, [id]: state }));
  }, []);

  useEffect(() => {
    let live = true;
    async function init() {
      const [history, bindings] = await Promise.all([getSessions(), "__TAURI_INTERNALS__" in window
        ? invoke<TaskTree[]>("list_task_worktrees") : Promise.resolve([])]);
      if (!live) return;
      const records = bindings || [];
      const liveIds = "__TAURI_INTERNALS__" in window ? await invoke<string[]>("active_task_sessions").catch(()=>[]) : [];
      await queue.initialize(liveIds || []);
      if(!live)return;
      const restore = new Map<string,string>();
      for(const job of queue.snapshot().jobs) {
        if(job.args && !restore.has(job.session)) restore.set(job.session,job.project);
      }
      setThreads([...restore].map(([id,project])=>({id,project})));
      setTrees(Object.fromEntries(records.map(t => [t.session_id, t])));
      setOwners(prev => ({ ...prev, ...Object.fromEntries(restore), ...Object.fromEntries(records.map(t => [t.session_id, t.project])) }));
      setSessions(history);
      setReady(true);
    }
    init().catch(e => { if (live) setError("无法载入任务工作树：" + String(e)); });
    return () => { live = false; };
  }, [attempt]);

  useEffect(() => { localStorage.setItem("thread-projects", JSON.stringify(owners)); }, [owners]);
  useEffect(() => { studio.onRunning(running, waiting); }, [running, waiting]);
  useEffect(() => { studio.onTitle(active?.title || ""); }, [active?.title]);
  useEffect(() => { studio.onCount(active?.changes || 0); }, [active?.changes]);
  useEffect(() => { studio.onScope(current, trees[current]); }, [current, trees[current]]);
  useEffect(() => {
    if (!ready) return;
    let live = true;
    getSessions().then(list => { if (live) setSessions(list); });
    return () => { live = false; };
  }, [running, ready]);

  const repair=schedule.jobs.find(j=>j.session===current && j.repair)?.repair;
  useEffect(()=>{
    if(!ready)return;
    for(const j of schedule.jobs) {
      if(j.repair && !j.repair.checked && j.phase==="done" && queue.claimRecheck(j.id))
        void recheck({sessionId:j.session,project:j.project},j.repair);
    }
  },[ready,schedule.jobs]);

  const launch=useCallback<Launch>(async({project,context,prompt,agent,baseline})=>{
    if(!project || !prompt.trim())throw Error("缺少项目或任务说明");
    const id=await newSession();
    if(!id)throw Error("无法创建任务会话");
    const tree=baseline?(await invoke<{tree:TaskTree}>("create_repair_tree",{
      sessionId:baseline.sessionId,project,request:{new_session:id,source:baseline.source,head:baseline.head,version:baseline.version || baseline.head}
    })).tree:await invoke<TaskTree>("create_task_worktree",{sessionId:id,projectPath:project});
    setTrees(prev=>({...prev,[id]:tree}));
    setOwners(prev=>({...prev,[id]:project}));
    setThreads(prev=>[...prev,{id,project}]);
    return queue.enqueue([id,prompt,"agent",agent || "orchestrator",undefined,false,undefined,undefined,tree.path],
      project,"","",defaults,false,undefined,context);
  },[]);
  useEffect(()=>{if(ready)return startWorkflows(launch,project);},[ready,project,launch]);

  const fix:Fix=async(audit,issue)=>{
    if(!audit.head || !audit.version || !project || busy(active) || changing.current)throw Error("当前任务不可用");
    const id=await newSession();
    if(!id)throw Error("无法创建修复会话");
    const {tree,base}=await invoke<{tree:TaskTree;base:string}>("create_repair_tree",{
      sessionId:current,project,request:{source:audit.source,head:audit.head,version:audit.version,new_session:id}
    });
    setTrees(prev=>({...prev,[id]:tree}));
    setOwners(prev=>({...prev,[id]:project}));
    queue.enqueue([id,repairPrompt(issue),"agent","orchestrator",undefined,false,undefined,undefined,tree.path],
      project,"","",defaults,false,{base,issue,origin:current});
    studio.closeDelivery();
    activate({id,project});
    studio.onChat();
  };

  function activate(thread: Thread) {
    setThreads(prev => prev.some(t => t.id === thread.id) ? prev : [...prev, thread]);
    last.current.set(thread.project, thread.id);
    setCurrent(thread.id);
    setError("");
  }

  async function change(action: () => Promise<void>) {
    if (changing.current) return;
    changing.current = true;
    setPending(true);
    setError("");
    try { await action(); }
    catch (e) { setError(String(e)); }
    finally { changing.current = false; setPending(false); }
  }

  async function create(isolated = false, focus = true) {
    if (isolated && !project) throw new Error("请先打开 Git 项目");
    const id = "__TAURI_INTERNALS__" in window ? await newSession() : crypto.randomUUID();
    if (!id) throw new Error("无法创建任务");
    if (isolated) {
      const tree = await invoke<TaskTree>("create_task_worktree", { sessionId: id, projectPath: project });
      setTrees(prev => ({ ...prev, [id]: tree }));
    }
    setOwners(prev => ({ ...prev, [id]: project }));
    activate({ id, project });
    if (focus) studio.onChat();
  }

  useEffect(() => {
    if (!ready || pending || error || (selected && selected.project === project)) return;
    const id = last.current.get(project);
    const timer = window.setTimeout(() => {
      if (id) setCurrent(id);
      else void change(() => create(false, false));
    }, 0);
    return () => clearTimeout(timer);
  }, [ready, project, pending, selected, error]);

  function select(id: string) {
    void change(async () => {
      const owner = owners[id] ?? project;
      if (owner && owner !== project) {
        const workspace = studio.workspaces.find(w => w.path === owner);
        if (!workspace) throw new Error("请先打开项目 " + owner);
        if (!await studio.onWorkspace(workspace)) return;
      }
      if (!owners[id] && project) {
        setOwners(prev => ({ ...prev, [id]: project }));
        setThreads(prev => prev.map(t => t.id === id ? { ...t, project } : t));
        if (last.current.get("") === id) last.current.delete("");
      }
      if (archive[id]) {
        const next = { ...archive };
        delete next[id];
        localStorage.setItem("archived-tasks", JSON.stringify(next));
        setArchive(next);
      }
      activate({ id, project: owner || project });
      studio.onChat();
    });
  }

  function release() {
    const tree = trees[current];
    if (!tree || busy(active) || !studio.canRelease(tree.path)) return;
    if (!confirm("移除工作树目录 " + tree.path + "？分支 " + tree.branch + " 会保留。关联的终端将停止。此会话后续将在本地项目运行。")) return;
    void change(async () => {
      await invoke("release_task_worktree", { sessionId: current });
      queue.forget(current);
      stopSession(current); clearAudits(current);
      studio.onDispose(current);
      setTrees(prev => { const next = { ...prev }; delete next[current]; return next; });
      setStates(prev => ({ ...prev, [current]: { ...prev[current], changes: 0 } }));
      studio.onChat();
    });
  }

  function toggleArchive(id: string, title?: string) {
    if (busy(states[id]) || pending) return;
    const next = { ...archive };
    if (!title) { select(id); return; }
    next[id] = title;
    try { localStorage.setItem("archived-tasks", JSON.stringify(next)); }
    catch { setError("保存归档失败，请检查本地存储空间"); return; }
    setArchive(next);
    for (const [key, value] of last.current) if (value === id) last.current.delete(key);
    if (current === id) setCurrent(threads.find(t => t.id !== id && !next[t.id] && t.project === project)?.id || "");
  }

  function remove(id: string) {
    if (busy(states[id]) || trees[id]) return;
    void change(async () => {
      if (!await deleteSession(id)) throw new Error("删除会话失败");
      queue.forget(id);
      stopSession(id); clearAudits(id);
      studio.onDispose(id);
      setOwners(prev => { const next = { ...prev }; delete next[id]; return next; });
      setThreads(prev => prev.filter(t => t.id !== id));
      setSessions(prev => prev.filter(t => t.id !== id));
      setStates(prev => { const next = { ...prev }; delete next[id]; return next; });
      for (const [path, value] of last.current) if (value === id) last.current.delete(path);
      if (current === id) setCurrent("");
    });
  }

  function renamed(id: string, title: string) {
    setSessions(prev => [{ id, title, created_at: "", message_count: 0 }, ...prev.filter(s => s.id !== id)]);
  }

  const rows = new Map(sessions.filter(s => s.message_count || trees[s.id]).map(s => [s.id, s]));
  for (const t of Object.values(trees)) if (!rows.has(t.session_id))
    rows.set(t.session_id, { id: t.session_id, title: t.branch, message_count: 0, created_at: "" });
  for (const t of threads) {
    const state = states[t.id];
    const row = rows.get(t.id);
    rows.set(t.id, { id: t.id, title: state?.title || row?.title || (trees[t.id] ? "独立任务" : "新建任务"),
      message_count: row?.message_count || 0, created_at: row?.created_at || "" });
  }
  const ordered = [...rows.values()].sort((a,b) => Number(busy(states[b.id])) - Number(busy(states[a.id])));
  const onNew = (isolated = false) => void change(() => create(isolated));

  const unresolved=schedule.jobs.filter(j=>j.phase==="interrupted").length;
  const queued=schedule.jobs.filter(pendingJob).length;
  return <>
    {ready && studio.queueOpen && <TaskCenter project={project} launch={launch} state={schedule} current={current} options={plans[current] || defaults}
      configure={options=>setPlans(prev=>({...prev,[current]:options}))} close={()=>studio.onQueue(false)}
      states={states} select={id=>{studio.onQueue(false); select(id);}}/>}
    {!error && !pending && !studio.queueOpen && (schedule.warning || unresolved || (queued && schedule.paused)) ?
      <div className="task-notice" role="status">{schedule.warning || (unresolved ? unresolved+" 个任务待恢复" : queued+" 个任务等待恢复调度")}
        <button onClick={()=>studio.onQueue(true)}>查看队列</button></div>:null}
    {studio.deliveryOpen && selected && project && <DeliveryPanel launch={launch} fix={fix} repair={repair} key={current} id={current} project={project}
      isolated={!!trees[current]} title={active?.title || rows.get(current)?.title || "任务"}
      dirty={!studio.canRelease(project, true) || (!!trees[current] && !studio.canRelease(trees[current].path, true))}
      locked={pending || busy(active) || threads.some(t => t.project === project && !trees[t.id] && busy(states[t.id]))}
      close={studio.closeDelivery} refresh={studio.onDelivered} open={studio.onFile}
      archive={() => { studio.closeDelivery(); toggleArchive(current, rows.get(current)?.title || current); }}/> }
    {studio.rail && <TaskRail archive={archive} onArchive={toggleArchive} {...studio} sessions={ordered} current={current} states={states} trees={trees}
      pending={pending || !ready} owners={owners} onCreate={onNew} onSelect={select} onDelete={remove}
      onRename={(id, value) => void change(async () => renamed(id, await renameSessionTitle(id, value)))}/>}
    {(error || pending) && <div className="task-notice" role="status">
      {error ? <><AlertCircle size={16}/>{error}
        {ready ? <button title="关闭" onClick={() => setError("")}><X size={15}/></button>
          : <button onClick={() => { setError(""); setAttempt(n => n + 1); }}>重试</button>}</> : "正在准备任务…"}
    </div>}
    {threads.map(thread => {
      const id = thread.id;
      const tree = trees[id];
      const root = tree?.path || thread.project;
      const foreground = id === current;
      if (!foreground && !recent.includes(id) && reported[id]?.releasable && !latestJob(schedule.jobs, id)) return null;
      return <ChatPanel key={id + (tree?.path || "")} {...studio}
        job={latestJob(schedule.jobs,id)} owner={thread.project} options={plans[id] || defaults} onScheduled={onScheduled}
        sessionId={id} selected={foreground} tree={tree}
        storedTitle={sessions.find(s => s.id === id)?.title} projectPath={root}
        visible={foreground && studio.visible} reviewOpen={foreground && studio.reviewOpen}
        onState={report} onSelect={select} onNew={onNew} onRename={renamed} onRelease={release}
        sharedBusy={!tree && threads.some(t => t.id !== id && !trees[t.id] && t.project === root && busy(states[t.id]))}
      />;
    })}
  </>;
}
