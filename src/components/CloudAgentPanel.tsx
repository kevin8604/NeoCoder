import { useState, useEffect, useCallback, useRef } from "react";
import {
  listCloudTasks, startCloudAgent,
  cancelCloudTask,
  resumeCloudTask,
  listenToEvent,
  type CloudTask,
} from "../hooks/useTauri";
import { Cloud, X, RefreshCw, Link, Play } from "lucide-react";

import DeliveryPanel from "./DeliveryPanel";
import {invoke} from "@tauri-apps/api/core";

export default function CloudAgentPanel({active,project,sessionId,dirty,refresh}:{
  active:boolean;
  project?:string|null; sessionId:string; dirty:boolean; refresh:()=>void;
}) {
  const [prompt,setPrompt]=useState("");
  const [busy,setBusy]=useState(false);
  const [selected,select]=useState<string>();
  const [released,setReleased]=useState<string[]>([]);
  const [tasks, setTasks] = useState<CloudTask[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const latest=useRef(0);
  const loadTasks = useCallback(async () => {
    const request=++latest.current;
    setLoading(true);
    try {
      const result = await listCloudTasks();
      if(request===latest.current)setTasks(result);
    } catch {
      if(request===latest.current)setError("后台任务加载失败");
    }
    if(request===latest.current)setLoading(false);
  }, []);

  useEffect(() => {
    if(active)void loadTasks();
    return ()=>{latest.current++;};
  }, [active,loadTasks]);

  useEffect(() => {
    if(!active)return;
    let disposed=false;
    const stops:Array<()=>void>=[];
    const track=(stop:(()=>void)|null|undefined)=>{
      if(!stop)return;
      if(disposed)stop();else stops.push(stop);
    };
    void listenToEvent("cloud-agent-event",()=>{void loadTasks();}).then(track);
    void listenToEvent<{ConfirmRequest?:unknown;ConfirmResolved?:unknown}>("chat-event",event=>{
      if(event.ConfirmRequest || event.ConfirmResolved)void loadTasks();
    }).then(track);
    return ()=>{disposed=true;stops.forEach(stop=>stop());};
  },[active,loadTasks]);

  // Auto-refresh for running tasks
  useEffect(() => {
    if(!active)return;
    const hasRunning = tasks.some((t) => t.status === "pending" || t.status === "running");
    if(!hasRunning)return;
    const interval = setInterval(loadTasks, 3000);
    return () => clearInterval(interval);
  }, [active,tasks, loadTasks]);

  async function operate(action:()=>Promise<void>){
    setBusy(true);setError(null);
    try{await action();await loadTasks();}
    catch(e){setError(String(e));}
    finally{setBusy(false);}
  }
  function start(){
    if(!project || !sessionId || !prompt.trim())return;
    void operate(async()=>{
      const id=await startCloudAgent(prompt.trim(),sessionId,undefined,project);
      if(!id)throw Error("后台任务未能启动，请检查项目设置");
      setPrompt("");
    });
  }
  function retry(task:CloudTask){
    const legacyProject=task.project?undefined:project || undefined;
    if(!task.project && !legacyProject)return;
    const publish=task.pr_config
      ? "\n原任务包含自动推送与创建 PR，目标为 "+task.pr_config.remote+"/"+task.pr_config.branch_name+"。":"";
    const summary=legacyProject?"旧任务缺少项目记录。确认绑定以下仓库并从 HEAD 新建工作树？":task.worktree?"将在原工作树中重新执行任务指令，请先核对已有修改。":"将在原项目创建工作树并重新执行任务指令。";
    if(!confirm(summary+"\n"+(legacyProject || task.worktree?.path || task.project)+publish))return;
    void operate(async()=>{
      if(!await resumeCloudTask(task.id,legacyProject))throw Error("重试失败，请检查项目、原 PR 目标或任务状态");
    });
  }
  const current=tasks.find(t=>t.id===selected);
  async function release(task:CloudTask){
    if(!task.worktree || !confirm("移除干净的工作树目录并保留分支？移除后不能再重试此任务。"))return;
    const sessionId=task.worktree.session_id;
    await operate(async()=>{
      await invoke("release_task_worktree",{sessionId});
      setReleased(prev=>[...prev,task.id]);
    });
  }

  const formatTime = (ts: number): string => {
    const d = new Date(ts * 1000);
    return d.toLocaleTimeString();
  };

  const statusLabel = (status: string): string => {
    switch (status) {
      case "pending": return "等待启动";
      case "running": return "运行中";
      case "completed": return "已完成";
      case "failed": return "失败";
      case "cancelled": return "已取消";
      case "interrupted": return "已中断";
      default: return status;
    }
  };

  const statusClass = (status: string): string => {
    switch (status) {
      case "completed": return "status-dot connected";
      case "running": return "status-dot connecting";
      case "interrupted": return "status-dot disconnected";
      case "failed": return "status-dot disconnected";
      case "cancelled": return "status-dot disconnected";
      default: return "status-dot connecting";
    }
  };

  const isResumable = (status: string): boolean =>
    status === "interrupted" || status === "failed";

  return (
    <div className="cloud-agent-panel">
      <div className="cloud-agent-header">
        <h3><Cloud size={15} /> 后台 Agent</h3>
        <button className="file-explorer-action-btn" onClick={loadTasks} title="刷新任务">
          <RefreshCw size={13} />
        </button>
      </div>

      {error && (
        <div className="file-explorer-error">
          {error}
          <button onClick={() => setError(null)}><X size={12} /></button>
        </div>
      )}

      {project && <form className="ops cloud-compose" onSubmit={e=>{e.preventDefault();start();}}>
        <label>从当前项目 HEAD 创建独立后台任务
          <textarea className="settings-input" value={prompt} disabled={busy}
            placeholder="输入任务目标，不含未提交变更" onChange={e=>setPrompt(e.target.value)}/>
        </label>
        <button disabled={busy || !sessionId || !prompt.trim()}>在独立工作树运行</button>
      </form>}
      {current?.worktree && <DeliveryPanel id={current.worktree.session_id}
        project={current.worktree.project} title={current.message.slice(0,50)} isolated dirty={dirty}
        locked={current.status==="running" || current.status==="pending"}
        close={()=>select(undefined)} refresh={refresh}/>}
      <div className="cloud-agent-list ops">
        {loading && tasks.length === 0 ? (
          <div className="cloud-agent-empty">正在加载…</div>
        ) : tasks.length === 0 ? (
          <div className="cloud-agent-empty">
            <p>还没有后台任务</p>
            <p className="hint">{project?"在上方输入目标并启动，也可以由 Agent 派发子任务。":"请先打开已提交的 Git 项目。"}</p>
          </div>
        ) : (
          tasks
            .slice()
            .sort((a, b) => b.created_at - a.created_at)
            .map((task) => (
              <div key={task.id} className={`cloud-task-card ${task.status}`}>
                <div className="cloud-task-header">
                  <span className={statusClass(task.status)} />
                  <span className="cloud-task-status">
                    {statusLabel(task.status)}
                  </span>
                  <span className="cloud-task-time">
                    {formatTime(task.created_at)}
                  </span>
                  {(task.status === "pending" || task.status === "running") && (
                    <button
                      className="cloud-task-cancel"
                      disabled={busy} onClick={() => operate(async()=>{if(!await cancelCloudTask(task.id))throw Error("取消失败，请刷新任务状态")})}
                      title="取消任务"
                    >
                      <X size={12} />
                    </button>
                  )}
                  {isResumable(task.status) && (task.project || project) && !task.released && !released.includes(task.id) && (
                    <button
                      className="cloud-task-cancel"
                      disabled={busy} onClick={() => retry(task)}
                      title="重试任务"
                    >
                      <Play size={12} />
                    </button>
                  )}
                </div>
                {task.project && <small title={task.project}>{task.project}</small>}
                <div className="cloud-task-message">{task.message}</div>
                {task.approvals?.map(a=><div key={a.confirm_id} className="cloud-approval">
                  <b>等待确认 · {a.tool_name}</b><pre>{a.description}</pre>
                  {[false,true].map(allowed=><button key={String(allowed)} disabled={busy}
                    onClick={()=>operate(()=>invoke<void>("answer_confirm",{confirmId:a.confirm_id,allowed}))}>
                    {allowed?"允许本次":"拒绝"}</button>)}
                </div>)}
                {task.released && <small>工作树已移除或不可用</small>}
                {!task.project && isResumable(task.status) && <small>旧任务 · 请打开原项目，点击重试并确认绑定。</small>}
                {task.error && <p role="alert">{task.error}</p>}
                {task.worktree && !task.released && !released.includes(task.id) && <div style={{overflowWrap:"anywhere"}}>
                  <small>{task.worktree.path}</small>
                  <div className="audit-row">
                    <button disabled={busy} onClick={()=>select(task.id)}>变更与合并</button>
                    <button disabled={busy || dirty || ["pending","running"].includes(task.status)}
                      onClick={()=>release(task)}>移除工作树</button>
                  </div>
                </div>}
                {task.result && (
                  <div className="cloud-task-result">
                    <details>
                      <summary>查看完整结果</summary>
                      <pre>{task.result}</pre>
                    </details>
                  </div>
                )}
                {task.pr_url && (
                  <div className="cloud-task-pr">
                    <Link size={12} />{" "}
                    <a href={task.pr_url} target="_blank" rel="noopener noreferrer">
                      Pull Request
                    </a>
                  </div>
                )}
                {task.completed_at && (
                  <div className="cloud-task-completed">
                    {statusLabel(task.status)} · {formatTime(task.completed_at)}
                  </div>
                )}
                {task.status === "interrupted" && (
                  <div className="cloud-task-completed">
                    上次退出时任务中断，重试前请先核对工作树。
                  </div>
                )}
              </div>
            ))
        )}
      </div>

      {tasks.some((t) => t.status === "running") && (
        <div className="cloud-agent-footer">
          <span className="loading-dot" /> 后台任务运行中…
        </div>
      )}
    </div>
  );
}
