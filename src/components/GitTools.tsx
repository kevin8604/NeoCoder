import { invoke } from "@tauri-apps/api/core";
import { useState } from "react";
import type {Target} from "./auditStore";

export function History({target}:{target:Target}) {
  const [graph,setGraph]=useState("");
  const [offset,setOffset]=useState(0);
  const [details,setDetails]=useState("");
  const [busy,setBusy]=useState(false);
  async function load(page:number,commit?:string){
    setBusy(true);setDetails("");
    try {
      const text=await invoke<string>("task_history",{...target,offset:page,commit});
      if(commit)setDetails(text);
      else {setGraph(text || "没有更多提交");setOffset(page);}
    } catch(e){setDetails(String(e));}finally{setBusy(false);}
  }
  return <details className="ops" onToggle={e=>{if(e.currentTarget.open && !graph && !busy)void load(0);}}>
    <summary>分支图与提交历史</summary>
    <div className="audit-row">
      <button disabled={busy} onClick={()=>load(0)}>刷新</button>
      <button disabled={busy || !offset} onClick={()=>load(offset-50)}>上一页</button>
      <span>第 {offset/50+1} 页 · 本地及远端跟踪分支</span>
      <button disabled={busy || graph==="没有更多提交"} onClick={()=>load(offset+50)}>下一页</button>
    </div>
    <div className="graph">{graph.split("\n").map((line,i)=>{
      const m=/\b([a-f0-9]{64}|[a-f0-9]{40})\b/.exec(line);
      return m?<button key={i} disabled={busy} title={m[0]} onClick={()=>load(offset,m[0])}>{line.replace(m[0],m[0].slice(0,9))}</button>:<div key={i}>{line}</div>;
    })}</div>
    {details && <pre>{details}</pre>}
  </details>;
}

type Versions={original:string;ours:string;theirs:string};
export function ConflictEditor(p:{target:Target;heads:object;path:string;disabled:boolean;lock:(v:boolean)=>void;refresh:()=>Promise<void>}) {
  const [data,setData]=useState<Versions>();
  const [text,setText]=useState("");
  const [error,setError]=useState("");
  const [busy,setBusy]=useState(false);
  async function edit(save=false) {
    if(save && !confirm("将编辑结果写入并暂存 "+p.path+"？"))return;
    p.lock(true);setBusy(true);setError("");
    try{
      const value=await invoke<Versions>("task_conflict",{...p.target,request:{path:p.path,heads:p.heads,
        original:data?.original,result:save && data?.original.includes("\r\n")?text.replace(/\r?\n/g,"\r\n"):save?text:undefined}});
      if(save){setData(undefined);await p.refresh();}
      else {setData(value);setText(value.original);}
    }catch(e){setError(String(e));}finally{p.lock(false);setBusy(false);}
  }
  return <div className="ops">
    {!data?<button disabled={p.disabled || busy} onClick={()=>edit()}>三栏解决冲突</button>:<>
      <div className="merge-grid">
        <label>任务版本<textarea readOnly value={data.ours}/></label>
        <label>合并结果 · 可编辑<textarea value={text} disabled={busy} spellCheck={false} onChange={e=>setText(e.target.value)}/></label>
        <label>目标版本<textarea readOnly value={data.theirs}/></label>
      </div>
      <div className="audit-row">
        <button disabled={busy} onClick={()=>setText(data.ours)}>填入任务版</button>
        <button disabled={busy} onClick={()=>setText(data.theirs)}>填入目标版</button>
        <button disabled={busy} onClick={()=>setText(data.original)}>还原</button>
        <button disabled={p.disabled || busy} onClick={()=>edit(true)}>保存并暂存</button>
        <button disabled={busy} onClick={()=>setData(undefined)}>收起并丢弃编辑</button>
      </div>
    </>}
    {error && <p role="alert" className="minus">{error}</p>}
  </div>;
}
