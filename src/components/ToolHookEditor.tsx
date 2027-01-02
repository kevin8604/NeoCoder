import {useState} from "react";

export type ToolRule = {
  enabled:boolean; event:"before"|"after"|"error"; action:"deny"|"confirm"|"notify";
  tool:string; message:string; timeout_seconds:number;
};
const example:ToolRule={enabled:false,event:"before",action:"confirm",tool:"write_file",
  message:"写入前请核对目标文件",timeout_seconds:60};

export default function ToolHookEditor({rules,onChange}:{rules:ToolRule[];onChange:(rules:ToolRule[])=>void}){
  const [raw,setRaw]=useState("");
  const [error,setError]=useState("");
  const edit=(i:number,patch:Partial<ToolRule>)=>onChange(rules.map((r,j)=>i===j?{...r,...patch}:r));
  async function importRules(){
    try{
      const {invoke}=await import("@tauri-apps/api/core");
      const incoming=await invoke<ToolRule[]>("validate_tool_hooks",{rules:JSON.parse(raw)});
      if(incoming.length+rules.length>64)throw Error("规则总数不能超过 64 条");
      onChange([...rules,...incoming.map(r=>({...r,enabled:false}))]);
      setError("");setRaw("");
    }catch(e){setError(String(e));}
  }
  return <details className="ops tool-hook-editor">
    <summary>工具 Hooks · 已启用 {rules.filter(r=>r.enabled).length} / {rules.length}</summary>
    <p>保存设置后对新 Agent 生效。工具名支持精确匹配或 *。拒绝优先于确认，通知写入任务日志。不会放宽沙箱限制。</p>
    {rules.map((r,i)=><fieldset key={i} className="rule">
      <legend><label><input type="checkbox" checked={r.enabled}
        onChange={e=>edit(i,{enabled:e.target.checked})}/>启用规则 {i+1}</label></legend>
      <div className="audit-row">
        <select aria-label="执行时机" value={r.event} onChange={e=>{
          const event=e.target.value as ToolRule["event"];
          edit(i,{event,action:event==="before"?r.action:"notify"});
        }}>
          <option value="before">执行前</option><option value="after">执行后</option><option value="error">工具报错</option>
        </select>
        <select aria-label="处理方式" value={r.action} onChange={e=>edit(i,{action:e.target.value as ToolRule["action"]})}>
          <option value="notify">通知</option>
          {r.event==="before" && <><option value="deny">拒绝</option><option value="confirm">确认</option></>}
        </select>
        <button type="button" onClick={()=>onChange(rules.filter((_,j)=>i!==j))}>移除</button>
      </div>
      <input className="settings-input" aria-label="工具名" value={r.tool} onChange={e=>edit(i,{tool:e.target.value})}/>
      <input className="settings-input" aria-label="规则提示" value={r.message} onChange={e=>edit(i,{message:e.target.value})}/>
      {r.action==="confirm" && <label>超时秒数 <input type="number" min={1} max={300}
        value={r.timeout_seconds} onChange={e=>edit(i,{timeout_seconds:Number(e.target.value)})}/></label>}
    </fieldset>)}
    <div className="audit-row">
      <button type="button" disabled={rules.length>=64} onClick={()=>onChange([...rules,{...example}])}>新增规则</button>
      <button type="button" onClick={()=>setRaw(JSON.stringify(rules,null,2))}>导出 JSON</button>
      <button type="button" disabled={!raw.trim()} onClick={importRules}>追加导入并停用</button>
    </div>
    <textarea aria-label="工具规则 JSON" placeholder="在此粘贴或复制 CLI 通用规则 JSON 数组" className="settings-input"
      rows={4} value={raw} onChange={e=>setRaw(e.target.value)}/>
    {error && <p role="alert">{error}</p>}
  </details>;
}
