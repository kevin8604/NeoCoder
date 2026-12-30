import {useState} from "react";
import {invoke} from "@tauri-apps/api/core";
import {ImportPack,download} from "./PackControls";
import {compareTeam,kinds,loadTeam,mergeTeam,parseTeam,teamPackage,type Delta,type Entry,type Team} from "./workspacePacks";

type Folder={id:string;path:string};
type Preview={changes:Delta[];other:Entry[];folder?:Folder;expected?:string|null};
const blank=():Entry=>({id:crypto.randomUUID(),kind:"rule",title:"",text:""});
export default function TeamPanel({project}:{project:string}){
  const [team,setTeam]=useState(()=>loadTeam(project)),[edit,setEdit]=useState(blank);
  const [folder,setFolder]=useState<Folder>(),[preview,setPreview]=useState<Preview>();
  const [message,setMessage]=useState(""),[query,search]=useState(""),[busy,setBusy]=useState(false);
  const filtered=team.entries.filter(e=>(e.title+e.text+kinds[e.kind]).toLowerCase().includes(query.toLowerCase()));
  function save(next:Team){
    const entries=parseTeam(JSON.stringify(teamPackage(next.entries)));
    if(next.active && JSON.stringify(entries.filter(e=>e.kind!=="member")).length>23950)
      throw Error("请先精简团队包或关闭上下文注入");
    const updated={...next,entries};
    localStorage.setItem("team.v1:"+project,JSON.stringify(updated));setTeam(updated);
  }
  async function run(fn:()=>void|Promise<void>){
    if(busy)return;
    setBusy(true);setMessage("");
    try{await fn();}catch(e){setMessage(String(e));}finally{setBusy(false);}
  }
  async function read(f:Folder){
    const expected=await invoke<string|null>("team_package",{id:f.id});
    const other=expected===null?[]:parseTeam(expected);
    const base=team.folder===f.path && expected!==null?team.base:[];
    setPreview({expected,folder:f,other,changes:compareTeam(base,team.entries,other)});
  }
  async function apply(push:boolean){
    if(!preview)return;
    const entries=mergeTeam(team.entries,preview.changes);
    const f=preview.folder;
    if(!confirm((push?"将选定的成员、规则、知识和记忆写入共享目录并更新本机。":"将选定的内容应用到本机。")+
      "请确认已核对共享内容。导入后上下文注入会关闭。"))return;
    if(push && f)await invoke("team_package",{id:f.id,expected:preview.expected,content:JSON.stringify(teamPackage(entries),null,2)});
    save({...team,entries,active:false,...(f?{base:push?entries:preview.other,folder:f.path}:{})});
    setPreview(undefined);setEdit(blank());setMessage(push?"已同步共享目录和本地内容":"已更新本地内容");
  }
  return <details className="ops">
    <summary>团队协作与知识库 · {team.entries.length} 条{team.active?" · 上下文已启用":""}</summary>
    <p>当前项目的成员信息仅记录职责。启用后，每次队列请求都会附带团队规则、项目知识和共享记忆。请先核对内容及模型可见范围。</p>
    <div className="audit-row">
      <label><input type="checkbox" disabled={busy || !!preview} checked={team.active} onChange={e=>{
        const active=e.target.checked;
        if(!active || confirm("允许将这些团队内容发送到当前项目使用的模型？包括自动化和已排队的任务。"))void run(()=>save({...team,active}));
      }}/>注入团队上下文</label>
      <button disabled={busy} onClick={()=>download("neocoder-team.json",teamPackage(team.entries))}>导出团队包</button>
      {!preview && !busy && <ImportPack label="导入团队包" apply={raw=>{
        const other=parseTeam(raw);setPreview({other,changes:compareTeam([],team.entries,other)});setMessage("");
      }}/>}
    </div>
    <div className="audit-row">
      <button disabled={busy || !!preview} onClick={()=>run(async()=>{
        const f=await invoke<Folder|null>("team_folder");if(f){setFolder(f);await read(f);}
      })}>选择共享目录</button>
      {folder && <button disabled={busy || !!preview} onClick={()=>run(()=>read(folder))}>预览同步</button>}
      <small>{folder?.path || team.folder} {folder && " · neocoder-team.json"}</small>
    </div>
    {preview?<div className="rule">
      <strong>{preview.folder?"目录同步":"团队包导入"} · {preview.changes.length} 项差异</strong>
      <p>每项选择最终版本。两侧都改动时须手动选择。仅应用到本机不会写入共享目录。</p>
      {preview.changes.map((d,i)=><div className="rule" key={d.id}>
        <strong>{d.conflict?"冲突 · ":""}{d.local?.title || d.other?.title}</strong>
        <div className="pack-diff">{[false,true].map(take=>{
          const entry=take?d.other:d.local;
          return <label key={String(take)}><input type="radio" checked={d.take===take} disabled={busy}
            onChange={()=>setPreview({...preview,changes:preview.changes.map((x,n)=>i===n?{...x,take}:x)})}/>
            {take?"来源":"本机"} · {entry?kinds[entry.kind]+" · "+entry.title:"不存在（删除）"}
            <pre>{entry?.text}</pre></label>;
        })}</div>
      </div>)}
      <div className="audit-row">
        <button disabled={busy} onClick={()=>run(()=>apply(false))}>仅应用到本机</button>
        {preview.folder && <button disabled={busy} onClick={()=>run(()=>apply(true))}>应用并发布到共享目录</button>}
        <button disabled={busy} onClick={()=>setPreview(undefined)}>取消</button>
      </div>
    </div>:<>
      <form className="hook-form" onSubmit={e=>{e.preventDefault();void run(()=>{
        if(team.active && !confirm("此修改将影响后续模型上下文，确认保存？"))return;
        save({...team,entries:[...team.entries.filter(x=>x.id!==edit.id),edit]});setEdit(blank());
      });}}>
        <div className="audit-row">
          <select aria-label="条目类型" value={edit.kind} onChange={e=>setEdit({...edit,kind:e.target.value as Entry["kind"]})}>
            {Object.entries(kinds).map(([k,v])=><option key={k} value={k}>{v}</option>)}
          </select>
          <input required aria-label="条目标题" placeholder="名称或标题" maxLength={100} value={edit.title} onChange={e=>setEdit({...edit,title:e.target.value})}/>
        </div>
        <textarea required aria-label="条目内容" placeholder="职责、约定或要共享的内容" rows={3} maxLength={6000} value={edit.text} onChange={e=>setEdit({...edit,text:e.target.value})}/>
        <div className="audit-row"><button disabled={busy}>保存条目</button><button type="button" onClick={()=>setEdit(blank())}>清空表单</button></div>
      </form>
      <input aria-label="搜索团队知识" placeholder="搜索成员、规则和知识" value={query} onChange={e=>search(e.target.value)}/>
      {filtered.map(entry=><details key={entry.id} className="rule">
        <summary>{kinds[entry.kind]} · {entry.title}</summary><pre>{entry.text}</pre>
        <div className="audit-row"><button onClick={()=>setEdit(entry)}>编辑</button>
          <button onClick={()=>run(()=>{if(confirm("从本机移除 "+entry.title+"？")){
            save({...team,entries:team.entries.filter(x=>x.id!==entry.id)});if(edit.id===entry.id)setEdit(blank());
          }})}>删除</button></div>
      </details>)}
    </>}
    {message && <p role="status">{message}</p>}
  </details>;
}
