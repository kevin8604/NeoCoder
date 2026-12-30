import PluginPanel from "./PluginPanel";
import TeamPanel from "./TeamPanel";
import Workflows from "./Workflows";
import type {Launch} from "./operations";
import { useEffect, useRef, useState } from "react";
import { Check, ChevronRight, ListChecks, Pause, Play, SlidersHorizontal, X } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import { queue } from "./queueStore";
import { inFlight, latestJob, pendingJob, queueOrder, waitReason, type Job, type Options, type QueueState } from "./taskQueue";
import type { TaskState } from "./TaskWorkspace";

const priorities=["低","普通","高"];
const phaseNames={running:"运行中",queued:"排队中",retry:"待重试",done:"已完成",failed:"失败",interrupted:"待恢复",cancelled:"已取消",budget:"待继续"};
type Props={
  project:string; launch:Launch; state:QueueState; current:string; options:Options; configure:(options:Options)=>void;
  close:()=>void; select:(session:string)=>void; states:Record<string,TaskState>;
};

function Config({jobs,job,session,value,apply}:{jobs:Job[];job?:Job;session:string;value:Options;apply:(o:Options)=>void}) {
  const [options,set]=useState<Options>(value);
  const candidates=jobs.filter(j=>j.session!==session && (options.deps.includes(j.id) || inFlight(j) || !!j.args));
  return <form className="queue-config" onSubmit={e=>{e.preventDefault();apply(options);}}>
    <div className="remote-line">
      <strong>{job?"调整排队任务":"当前会话 · 下一次发送"}</strong>
      <label>优先级 <select aria-label="优先级" value={options.priority} onChange={e=>set({...options,priority:+e.target.value})}>
        {priorities.map((v,i)=><option key={i} value={i}>{v}</option>)}
      </select></label>
      <label>自动重试 <select aria-label="自动重试" value={options.retries} onChange={e=>set({...options,retries:+e.target.value})}>
        {[0,1,2,3].map(n=><option key={n} value={n}>{n?n+" 次":"关闭"}</option>)}
      </select></label>
    </div>
    <div className="queue-deps">
      <small>前置任务 · 全部成功后执行</small>
      {!candidates.length && <p>暂无可选依赖。可先在其他会话提交任务。</p>}
      {candidates.map(j=><label key={j.id} title={j.root}>
        <input type="checkbox" checked={options.deps.includes(j.id)} onChange={e=>set({...options,deps:e.target.checked?[...options.deps,j.id]:options.deps.filter(id=>id!==j.id)})}/>
        {j.title} · {phaseNames[j.phase]} · {j.id.slice(0,6)}
      </label>)}
      {options.deps.some(id=>!jobs.some(j=>j.id===id)) && <button type="button" onClick={()=>set({...options,deps:options.deps.filter(id=>jobs.some(j=>j.id===id))})}>移除失效依赖</button>}
    </div>
    {options.retries>0 && <small className="warn">网络超时、限流或服务暂不可用时重发原请求，可能重复执行工具并产生费用。</small>}
    <button className="primary"><Check size={14}/>应用设置</button>
  </form>;
}

export default function TaskCenter(p:Props) {
  const dialog=useRef<HTMLDialogElement>(null);
  const [editing,edit]=useState("");
  const [error,setError]=useState("");
  const [filter,setFilter]=useState("all");
  const [query,setQuery]=useState("");
  const {jobs,limit,paused,warning}=p.state;
  const active=jobs.filter(j=>j.phase==="running");
  const waiting=queueOrder(jobs);
  const attention=jobs.filter(j=>j.args && !inFlight(j));
  const history=jobs.filter(j=>!j.args && !inFlight(j));
  const selected=latestJob(jobs,p.current);
  useEffect(()=>{
    const el=dialog.current!;
    el.showModal();
    return ()=>el.close();
  },[]);
  function act(fn:()=>void) {
    setError("");
    try {fn();}catch(e){setError(String(e));}
  }
  const groups=[["运行中",active],["等待执行",waiting],["需要处理",attention],["历史",history]] as const;
  const label=(j:Job)=>{
    if(pendingJob(j)) return paused?"调度暂停":waitReason(j,jobs);
    const status=p.states[j.session]?.status;
    if(j.phase==="running" && status==="waiting")return "待确认";
    if(j.phase==="running" && status==="paused")return "已暂停";
    return phaseNames[j.phase];
  };
  function row(j:Job) {
    return <div className="queue-row" key={j.id}>
      <div className="queue-line">
        <b className={"queue-phase "+j.phase}>{label(j)}</b>
        <button className="queue-title" title={j.title} onClick={()=>p.select(j.session)}>{j.title}<ChevronRight size={14}/></button>
        {pendingJob(j) && <button title="修改优先级和依赖" onClick={()=>edit(editing===j.id?"":j.id)}><SlidersHorizontal size={14}/>调整</button>}
        {j.phase==="running" && <button onClick={()=>invoke("cancel_agent",{sessionId:j.session}).catch(e=>setError(String(e)))}>停止</button>}
        {j.args && !inFlight(j) && j.phase!=="budget" && <button onClick={()=>act(()=>{
          if(confirm("将按原请求重新执行。请确认已有文件变更，重试可能重复调用工具并产生费用。"))queue.retry(j.id);
        })}>{j.phase==="failed"?"重试":"恢复"}</button>}
        {j.phase==="budget" && <button onClick={()=>p.select(j.session)}>回到会话继续</button>}
        {j.args && j.phase!=="running" && <button onClick={()=>{queue.cancel(j.id);edit("");}}>取消</button>}
      </div>
      <small>{j.mode.toUpperCase()} · {priorities[j.priority]}优先级 · 已执行 {j.attempts} 次 · {new Date(j.created).toLocaleString()} · {j.id.slice(0,6)}</small>
      {j.root && <small title={j.root}>{j.root}</small>}
      {!!j.deps.length && <small>依赖 {j.deps.map(id=>jobs.find(x=>x.id===id)?.title || "已移除").join("、")}</small>}
      {j.error && <p>{j.error}{j.phase==="retry" && " · 下次尝试 "+new Date(j.due).toLocaleTimeString()}</p>}
      {editing===j.id && pendingJob(j) && <Config job={j} session={j.session} jobs={jobs} value={j} apply={o=>act(()=>{queue.configure(j.id,o);edit("");})}/>}
    </div>;
  }
  return <dialog ref={dialog} className="delivery queue-center" aria-label="任务中心" onCancel={p.close}>
    <header><ListChecks size={18}/><strong>任务中心</strong><span>{active.length}/{limit} 运行中 · {waiting.length} 排队 · {attention.length} 待处理</span>
      <button title="关闭" onClick={p.close}><X size={16}/></button>
    </header>
    <section>
      <Workflows key={p.project} project={p.project} launch={p.launch} jobs={jobs} select={p.select}/>
      {p.project && <><PluginPanel key={"extensions"+p.project} project={p.project}/><TeamPanel key={"team"+p.project} project={p.project}/></>}
      <div className="queue-line">
        <label>最大并发 <select value={limit} onChange={e=>queue.settings(+e.target.value,paused)}>{Array.from({length:12},(_,i)=><option key={i}>{i+1}</option>)}</select></label>
        <button className={paused?"primary":""} onClick={()=>queue.settings(limit,!paused)}>
          {paused?<Play size={14}/>:<Pause size={14}/>}{paused?"恢复调度":"暂停调度"}</button>
        {p.current && <button onClick={()=>{setFilter("all");setQuery("");edit(editing?"":selected && pendingJob(selected)?selected.id:"next");}}>
          <SlidersHorizontal size={14}/>{editing?"收起设置":"调度设置"}</button>}
      </div>
      <p>同目录的 Agent 和 Edit 任务依次执行。等待审批、暂停中的任务占用并发名额。暂停调度只影响尚未开始的任务。</p>
      {paused && <p className="warn">队列已暂停。恢复调度将执行符合条件的排队任务。</p>}
      {(warning || error) && <p role="alert" className="minus">{error || warning}</p>}
      {editing==="next" && <Config session={p.current} jobs={jobs} value={p.options} apply={o=>{p.configure(o);p.close();}}/>}
      <div className="queue-line">
        <select aria-label="筛选状态" value={filter} onChange={e=>setFilter(e.target.value)}>
          <option value="all">全部任务</option>{groups.map(([name,rows])=><option key={name} value={name}>{name} · {rows.length}</option>)}
        </select>
        <input type="search" placeholder="搜索任务或目录" value={query} onChange={e=>setQuery(e.target.value)}/>
      </div>
      {!jobs.length && <p>发送消息后，任务将在这里显示。可先设置下一次发送的优先级、依赖和重试次数。</p>}
      {groups.map(([name,rows])=>{
        const list=rows.filter(j=>(j.title+" "+j.root).toLowerCase().includes(query.trim().toLowerCase()));
        return (filter==="all" || filter===name) && list.length>0 && <div key={name}><h4>{name} · {list.length}</h4>{list.map(row)}</div>;
      })}
    </section>
    <footer><span>待处理请求和附件保存在本机。恢复中断任务会重发请求。</span>
      <button disabled={!history.length} onClick={()=>queue.forget()}>清理无依赖的历史</button></footer>
  </dialog>;
}
