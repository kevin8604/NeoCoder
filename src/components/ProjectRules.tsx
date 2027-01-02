import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";

export type RuleGrant = {root:string, approved:Record<string,string>};
type Preview = {root:string, files:{path:string, sha256:string, text:string}[]};

export default function ProjectRules({project,sandbox,grants,onChange}:{
  project:string, sandbox:unknown, grants:RuleGrant[], onChange:(next:RuleGrant[])=>void
}) {
  const [target,setTarget]=useState("");
  const [preview,setPreview]=useState<Preview>();
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState("");
  const approved=grants.find(g=>g.root===preview?.root)?.approved ?? {};
  async function load(){
    setBusy(true);
    setPreview(undefined);
    setError("");
    try {
      setPreview(await invoke<Preview>("preview_project_rules",{
        project, sandbox, targets:target.trim()?[target.trim()]:[]
      }));
    } catch(e){setError(String(e));} finally {setBusy(false);}
  }
  function save(next:Record<string,string>){
    if(!preview)return;
    const others=grants.filter(g=>g.root!==preview.root);
    onChange(Object.keys(next).length?[...others,{root:preview.root,approved:next}]:others);
  }
  return <details className="project-rules">
    <summary>项目规则授权</summary>
    <p>仅将勾选并保存的规则发送给模型。根目录的 PROJECT_RULES.md 和 .neocoder/instructions.md 也需授权。文件修改后需重新确认。引用文件或文件夹时，子目录规则优先。</p>
    <p>{project || "请先打开项目"}</p>
    <input disabled={!project||busy} aria-label="规则适用路径" placeholder="相对路径，留空检查项目根目录"
      value={target} onChange={e=>{setTarget(e.target.value);setPreview(undefined);}}/>
    <button type="button" disabled={!project||busy} onClick={load}>预览规则</button>
    {error && <p role="alert">{error}</p>}
    {preview && <>
      {!preview.files.length && <p>未找到可读取的 CLAUDE.md、AGENTS.md、根目录 PROJECT_RULES.md 或 .neocoder/instructions.md。</p>}
      {preview.files.map(file=>{
        const active=approved[file.path]===file.sha256;
        return <section key={file.path}>
          <label><input type="checkbox" checked={active} onChange={e=>{
            const next={...approved};
            if(e.target.checked)next[file.path]=file.sha256;
            else delete next[file.path];
            save(next);
          }}/>{file.path} · {active?"已勾选":approved[file.path]?"内容已变化，暂停使用":"未授权"}</label>
          <pre>{file.text}</pre>
        </section>;
      })}
      {!!Object.keys(approved).length && <button type="button" onClick={()=>save({})}>撤销本项目全部授权（{Object.keys(approved).length}）</button>}
    </>}
  </details>;
}
