import { useState, useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { audits, listenAudits, auditPR, localAudit, recheck, remoteKey, subscribePR,
  type Fix, type Target, type Snapshot } from "./auditStore";
import type { Issue, Repair } from "./reviewLogic";
import type { Remote } from "./RemotePanel";

const scopes={work:"工作区",branch:"任务分支及工作区",commit:"最新提交",repair:"修复复审",remote:"PR"};
const levels={high:"高",medium:"中",low:"低"};
type Props={
  target:Target; isolated?:boolean; repair?:Repair; disabled:boolean; fix:Fix;
  setWriting:(v:boolean)=>void; open?:(path:string,line:number)=>void;
  pr?:{remote:Remote;number:number;sha:string;count:number}; draft?:(text:string)=>void;
};

export default function AuditPanel(p:Props) {
  const {target,pr,repair}=p;
  const key=pr?remoteKey(target.sessionId,pr.remote,pr.number):target.sessionId;
  const report=useSyncExternalStore(listenAudits,audits)[key];
  const [auto,setAuto]=useState(()=>subscribePR(key));
  const last=report?.source.kind;
  const [scope,setScope]=useState<"work"|"branch"|"commit"|"repair">(
    last && last!=="remote" && (last!=="repair" || repair)?last:repair?"repair":p.isolated?"branch":"work");
  const [saving,setSaving]=useState(false);
  const [error,setError]=useState("");
  const result=report?.result;
  const stale=!!pr && report?.head!==pr.sha;
  const loading=report?.status==="loading";
  function review() {
    setError("");
    if(pr)return void auditPR(target,pr.remote,pr.number,pr.sha,pr.count);
    if(scope==="repair" && repair)return void recheck(target,repair);
    void localAudit(target,{kind:scope});
  }
  async function act(issue:Issue,fix:boolean) {
    if(!report || saving || stale)return;
    if(fix && !confirm("将从审查版本创建独立 Worktree，排队运行修复 Agent 并在完成后调用模型复审。"+
      (pr?"可能需要获取远端提交，请仅处理可信来源。":"工作区快照只包含已跟踪文件。")+"继续？"))return;
    setSaving(true);p.setWriting(true);setError("");
    try {
      if(fix)await p.fix(report,issue);
      else {
        const snap=await invoke<Snapshot>("review_snapshot",{...target,source:report.source});
        if(snap.head!==report.head || snap.version!==report.version)throw Error("代码已变化，请重新审查。");
        if(report.source.kind==="commit") {
          const work=await invoke<Snapshot>("review_snapshot",{...target,source:{kind:"work"}});
          if(work.head!==snap.head || work.files.length || work.omitted)throw Error("工作区与提交不一致，请展开下方代码片段定位。");
        }
        p.open?.(snap.root+"/"+issue.path,issue.line);
      }
    } catch(e) {setError(e instanceof Error?e.message:String(e));}
    finally {setSaving(false);p.setWriting(false);}
  }
  return <div className="ai-audit">
    <div className="audit-row">
      <strong>AI 代码审查</strong>
      {!pr && <select aria-label="审查范围" value={scope} onChange={e=>setScope(e.target.value as typeof scope)}>
        {(["work","branch","commit","repair"] as const).map(k=>
          (k!=="repair" || repair) && (k!=="branch" || p.isolated) && <option key={k} value={k}>{scopes[k]}</option>)}
      </select>}
      <button disabled={loading || p.disabled || saving} onClick={review}>{loading?"审查中…":report?"重新审查":"开始审查"}</button>
      {pr && <label><input type="checkbox" checked={auto} disabled={saving || p.disabled}
        onChange={e=>{setAuto(subscribePR(key,e.target.checked));if(e.target.checked)review();}}/>
        刷新发现新版本时自动审查</label>}
    </div>
    <small>{pr?"可配合自动刷新使用，仅本次运行有效。":"仅审查已跟踪文件。"}差异将发送至当前模型。审查报告仅在本次运行保留。</small>
    {repair && <p>原问题 · {repair.issue.path}:{repair.issue.line}　{repair.issue.title}</p>}
    {error && <p role="alert" className="minus">{error}</p>}
    {report && <div role="status">
      <b>{scopes[report.source.kind]} {report.head?.slice(0,8)}</b>
      {loading && " · 排队或分析中，可关闭面板"}
      {stale && <span className="minus"> · PR 版本已更新，请重新审查</span>}
      {report.message && <p className="minus">{report.message}</p>}
      {result && <>
        {report.source.kind==="repair" && <strong className={result.resolution==="fixed"?"plus":"minus"}>
          {" · "+({fixed:"原问题已修复",unresolved:"原问题仍存在",uncertain:"尚无法确认修复"}[result.resolution])}</strong>}
        <p>{result.summary}</p>
        <small>覆盖 {report.excerpts?.length} 个文件 · 定位 {result.issues.length} 项</small>
        {!!(report.omitted || result.rejected) && <p className="minus">部分审查 · 跳过或截断至少 {report.omitted} 个文件，过滤 {result.rejected} 条无效报告，请人工核对。</p>}
      </>}
    </div>}
    {result?.issues.map((issue,i)=>{
      const location=issue.path+":"+issue.line;
      const lines=report.excerpts!.find(e=>e.path===issue.path)!.lines;
      const pos=lines.findIndex(row=>row.startsWith("+"+issue.line+": "));
      return <div className="audit-issue" key={i}>
        <strong><span className={issue.severity==="high"?"minus":""}>{levels[issue.severity]}风险</span> · {issue.title}</strong>
        <details open={!!pr}><summary><code>{location}</code></summary>
          <pre>{lines.slice(Math.max(0,pos-3),pos+4).map((row,n)=>
            <div key={n} className={row===lines[pos]?"focus-line":""}>{row}</div>)}</pre>
        </details>
        <p>{issue.detail}</p><p>建议 · {issue.suggestion}</p>
        <div className="audit-row">
          {p.open && <button disabled={saving || p.disabled} onClick={()=>act(issue,false)}>定位到编辑器</button>}
          {p.draft && <button disabled={stale || p.disabled || saving} onClick={()=>p.draft?.(
            location+" · "+issue.title+"\n"+issue.detail+"\n建议："+issue.suggestion)}>加入审查草稿</button>}
          <button disabled={stale || p.disabled || saving} onClick={()=>act(issue,true)}>创建独立修复</button>
        </div>
      </div>;
    })}
  </div>;
}
