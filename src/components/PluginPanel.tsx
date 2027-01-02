import {useState} from "react";
import {invoke} from "@tauri-apps/api/core";
import {download,ImportPack} from "./PackControls";
import {checkUpdate,parsePlugin,permissions,plugins,requested,type Plugin,type Permission} from "./workspacePacks";
import {triggers} from "./operations";

const sample={schema:"neocoder.plugin.v1",id:"notes",name:"说明助手",version:"1.0.0",
  commands:[{name:"outline",description:"整理提纲",prompt:"将下列内容整理为提纲：{{args}}"}],
  skills:[{name:"tests",description:"提出测试计划",prompt:"为下列变更列出测试边界，仅给出计划：{{args}}"}]};
function Contents({p}:{p:Plugin}){
  const m=p.manifest;
  return <>
    <b>{m.name} · {m.id} v{m.version}</b>
    <small>{p.signer?"签名已验证 · "+p.signer:"未签名 · 仅允许手动命令和技能"}</small>
    <details><summary>查看贡献内容</summary>
      {[...m.commands,...m.skills].map(c=><div key={c.name}><code>/{m.id}.{c.name}</code> · {c.description}<pre>{c.prompt}</pre></div>)}
      {m.hooks.map((h,i)=><div key={i}>{triggers[h.trigger]} · {h.title}<pre>{h.prompt}</pre></div>)}
      {m.mcp && <pre>{JSON.stringify(m.mcp,null,2)}</pre>}
    </details>
  </>;
}
export default function PluginPanel({project}:{project:string}){
  const [list,setList]=useState(()=>plugins(project)),[pending,setPending]=useState<Plugin>();
  const [signer,key]=useState(""),[message,say]=useState(""),[busy,setBusy]=useState(false);
  function save(id:string,p?:Plugin){
    const next=list.filter(x=>x.manifest.id!==id);
    if(p)next.push(p);
    localStorage.setItem("plugins.v1:"+project,JSON.stringify(next));setList(next);say("");
  }
  async function run(fn:()=>void|Promise<void>){
    setBusy(true);say("");
    try{await fn();}catch(e){say(String(e));}finally{setBusy(false);}
  }
  function permission(p:Plugin,k:Permission){
    const grants=p.grants.includes(k)?p.grants.filter(v=>v!==k):[...p.grants,k];
    save(p.manifest.id,{...p,grants});
  }
  async function mcp(p:Plugin){
    const m=p.manifest;
    if(p.server){
      await invoke("disconnect_mcp_server",{serverName:p.server});
      save(m.id,{...p,server:undefined});
    }else if(m.mcp && p.signer && p.enabled && p.grants.includes("mcp")){
      if(!confirm("将以本机权限启动以下 MCP 程序，重启应用时自动连接。工具仅供此项目使用，独立工作树需另行授权。请仅运行可信程序。\n"+JSON.stringify(m.mcp,null,2)))return;
      const name="plugin-"+crypto.randomUUID().slice(0,12);
      await invoke("connect_mcp_server",{config:{...m.mcp,name,project,env:[],enabled:true}});
      try{save(m.id,{...p,server:name});}
      catch(e){await invoke("disconnect_mcp_server",{serverName:name});throw e;}
    }
  }
  return <details className="ops">
    <summary>插件中心 · {list.filter(p=>p.enabled).length}/{list.length} 启用</summary>
    <p>当前项目的声明式插件。导入后请核对模板并授权，安装或更新后默认停用。签名包需从可信渠道另行取得 Ed25519 公钥。</p>
    <input aria-label="插件公钥" placeholder="可信公钥（Base64，未签名包留空）" value={signer} onChange={e=>{key(e.target.value);setPending(undefined);}}/>
    <div className="audit-row">
      <button onClick={()=>download("notes.json",sample)}>下载示例</button>
      <button onClick={()=>run(async()=>setPending(await parsePlugin(JSON.stringify(sample),"")))}>预览内置示例</button>
      {!busy && <ImportPack label="导入插件 JSON" apply={async raw=>{
        setPending(undefined);const p=await parsePlugin(raw,signer);setPending(p);
      }}/>}
    </div>
    {pending && <div className="rule">
      <Contents p={pending}/>
      <p>申请权限 · {requested(pending.manifest).map(k=>permissions[k]).join("、")}</p>
      <div className="audit-row"><button disabled={busy} onClick={()=>run(()=>{
        const id=pending.manifest.id;
        const old=list.find(p=>p.manifest.id===id);
        if(old){checkUpdate(old,pending);if(!confirm("用新版本替换 "+id+" 并重置所有授权？"))return;}
        save(id,pending);setPending(undefined);
      })}>安装或更新</button><button onClick={()=>setPending(undefined)}>取消</button></div>
    </div>}
    {list.map(p=><div key={p.manifest.id} className="rule">
      <Contents p={p}/>
      <div className="audit-row">{requested(p.manifest).map(k=><label key={k}>
        <input type="checkbox" disabled={busy || p.enabled} checked={p.grants.includes(k)} onChange={()=>run(()=>permission(p,k))}/>{permissions[k]}</label>)}
        <button disabled={busy || !!p.server || !p.grants.length} onClick={()=>run(()=>{
          if(!p.enabled && !confirm("启用 "+p.manifest.name+" 的以下权限？\n"+p.grants.map(k=>permissions[k]).join("、")+
            (p.grants.includes("hooks")?"\n事件会自动派发 Agent 并消耗模型额度。":"")))return;
          save(p.manifest.id,{...p,enabled:!p.enabled});
        })}>{p.enabled?"停用":"启用"}</button>
        {p.enabled && p.grants.includes("mcp") && <button disabled={busy} onClick={()=>run(()=>mcp(p))}>{p.server?"断开 MCP":"连接 MCP"}</button>}
        <button disabled={busy || !!p.server} onClick={()=>run(()=>{if(confirm("卸载 "+p.manifest.name+"？已派发任务不受影响。"))save(p.manifest.id);})}>卸载</button>
      </div>
      {p.server && <small>请先断开 {p.server} 再停用或卸载。</small>}
      {p.enabled && <small>输入 / 查看可用命令和技能。修改权限前请先停用。</small>}
    </div>)}
    {message && <p role="alert" className="minus">{message}</p>}
  </details>;
}
