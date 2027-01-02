import {connectorDraft,insertDraft,type IssueSummary} from "./previewLogic";
import RepositoryAccounts from "./RepositoryAccounts";
import CiPanel from "./CiPanel";
import {signal} from "./workflowStore";
import type {Launch} from "./operations";
import AuditPanel from "./AuditPanel";
import { auditPR, remoteKey, type Fix } from "./auditStore";
import { currentWatch, subscribe, startWatch, stopWatch, updateWatch } from "./remoteWatch";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ArrowUpFromLine, GitPullRequest, RefreshCw, Copy } from "lucide-react";

export type Remote = { host?:string;account?:string|null;name: string; destination: string; slug: string | null; provider: "gitlab"|"github"|"gitee"|null };
type Props = {
  launch:Launch; fix:Fix; close:()=>void;
  sessionId: string; project: string; branch: string; commit: string; base: string; title: string;
  locked: boolean; dirty: boolean; merging: boolean; setWriting: (v: boolean) => void;
};
type Pull = { number: number; title: string; state: string; draft: boolean; merged: boolean;
  head: { sha: string; label: string }; base: { ref: string }; changed_files: number; additions: number; deletions: number;
  user: { login: string }; body?: string };
export type Review = { id?: number|string; user: { login: string }; body: string; state?: string; path?: string; line?: number; commit_id?: string };
type FileDiff = { filename: string; patch?: string; additions: number; deletions: number; status: string };
type Run = { name: string; conclusion: string | null; status: string; html_url: string };
type Status = { context: string; state: string; description: string; target_url: string };
export type Report = { pr: Pull; checks?: { check_runs: Run[]; total_count: number };
  statuses?: { statuses: Status[]; total_count: number }; reviews?: Review[]; comments?: Review[]; warnings: string[]; auth: boolean };
type Overview = { base: string; items: Pull[]; auth: boolean };
type Action = { kind: string; [k: string]: unknown };
const events = { COMMENT: "发表评论", APPROVE: "批准", REQUEST_CHANGES: "要求修改" };
const labels: Record<string,string> = { success:"通过", failure:"失败", failed:"失败", error:"错误", pending:"等待中", queued:"排队中",
  running:"运行中",canceled:"已取消",manual:"需手动触发",created:"已创建",waiting_for_resource:"等待资源",
  in_progress:"运行中", skipped:"跳过", cancelled:"已取消", timed_out:"超时", neutral:"中立", action_required:"需要处理",
  APPROVED:"已批准", COMMENTED:"评论", CHANGES_REQUESTED:"要求修改", DISMISSED:"已撤销", PENDING:"待提交" };

export default function RemotePanel(p: Props) {
  const [revision,reload]=useState(0);
  const [remotes,setRemotes] = useState<Remote[]>([]);
  const [skipped,setSkipped] = useState<string[]>([]);
  const [name,setName] = useState("");
  const [error,setError] = useState("");
  const [pending,setPending] = useState(true);
  useEffect(() => {
    let live = true;setPending(true);setRemotes([]);setError("");
    invoke<{list: Remote[]; skipped: string[]}>("task_remotes", { sessionId:p.sessionId, project:p.project }).then(res => {
      if (!live) return;
      setRemotes(res.list);
      setSkipped(res.skipped);
      setName((res.list.find(r => r.name === "origin") || res.list[0])?.name || "");
    }).catch(e => { if (live) setError(String(e)); }).finally(() => { if (live) setPending(false); });
    return () => { live = false; };
  }, [p.sessionId,p.project,revision]);
  const remote = remotes.find(r => r.name === name);
  return <div className="remote-panel">
    <RepositoryAccounts locked={pending} reload={()=>reload(x=>x+1)}/>
    {error && <p className="minus" role="alert">{error}</p>}
    {skipped.map(s => <p key={s} className="warn">{s}</p>)}
    {remote ? <>
      <div className="remote-line">
        <select aria-label="推送远端" disabled={pending} value={name} onChange={e => setName(e.target.value)}>
          {remotes.map(r => <option key={r.name}>{r.name}</option>)}
        </select>
        <strong>{remote.destination}</strong>
      </div>
      <Repository key={JSON.stringify([name,remote.destination,remote.account,p.sessionId,revision])} {...p} remote={remote} pending={pending} setPending={setPending}/>
    </> : <p>{pending ? "读取远端配置…" : "没有可用的远端。请使用 Git 配置 HTTPS 或 SSH 推送地址。"}</p>}
  </div>;
}

function Repository(p: Props & {remote: Remote; pending: boolean; setPending: (v:boolean)=>void}) {
  const {remote,pending} = p;
  const lab=remote.provider==="gitlab";
  const gitee=remote.provider==="gitee";
  const platform=lab?"GitLab":gitee?"Gitee":"GitHub";
  const url="https://" + (remote.host || remote.provider+".com") + "/" + remote.slug + (lab?"/-/merge_requests/":gitee?"/pulls/":"/pull/");
  const {jobs,finished}=useSyncExternalStore(subscribe,currentWatch);
  const lastFinished=useRef(finished);
  const watchKey=(n?:number)=>JSON.stringify([p.sessionId,remote.name,remote.destination,remote.account,n || p.commit]);
  const watchTitle=platform+" · "+remote.slug;
  const reviewLabels=remote.provider==="github"?events:{...events,REQUEST_CHANGES:"要求修改（评论）"};
  const [notice,setNotice] = useState("");
  const [error,setError] = useState("");
  const [overview,setOverview] = useState<Overview>();
  const [ci,setCi] = useState<CI>();
  const [report,setReport] = useState<Report>();
  const [number,setNumber] = useState("");
  const [issue,setIssue] = useState("");
  const [issueDraft,setIssueDraft] = useState("");
  const [base,setBase] = useState(p.branch === p.base ? "" : p.base);
  const [title,setTitle] = useState(p.title);
  const [description,setDescription] = useState("");
  const [draft,setDraft] = useState(false);
  const [files,setFiles] = useState<FileDiff[]>();
  const [page,setPage] = useState(1);
  const [event,setEvent] = useState<keyof typeof events>("COMMENT");
  const [body,setBody] = useState("");
  const [outdated,setOutdated] = useState(false);
  const pr = report?.pr;
  const approval=remote.provider!=="github" && event==="APPROVE";
  const locked = p.locked || pending;
  const prJob=pr && jobs.find(j=>j.id===watchKey(pr.number));
  const ciJob=jobs.find(j=>j.id===watchKey());
  const send = <T,>(action: Action) => invoke<T>("task_remote_action", { sessionId:p.sessionId, project:p.project,
    request: { remote, branch:p.branch, commit:p.commit, action } });
  async function run(job:()=>Promise<void>, confirmText?: string) {
    if (pending || (confirmText && (p.locked || !confirm(confirmText)))) return;
    p.setPending(true);
    if (confirmText) p.setWriting(true);
    setError(""); setNotice("");
    try { await job(); } catch(e) { setError(String(e)); }
    finally { p.setPending(false); if (confirmText) p.setWriting(false); }
  }
  const target={sessionId:p.sessionId,project:p.project};
  function autoReview({pr}:Report) {
    if(pr.state==="open")void auditPR(target,remote,pr.number,pr.head.sha,pr.changed_files,true);
  }
  function acceptReport(result:Report, automatic=false) {
    const n=result.pr.number;
    if (result.pr.number !== pr?.number || result.pr.head.sha !== pr.head.sha) {
      setEvent("COMMENT"); setFiles(undefined); setPage(1);
      if (result.pr.number !== pr?.number) setBody("");
      setOutdated(result.pr.number === pr?.number && !!body);
    }
    autoReview(result);
    setReport(result);
    if (!automatic) setNumber(String(n));
  }
  async function inspect(n:number) {
    const result = await send<Report>({kind:"inspect",number:n});
    updateWatch(watchKey(n),result);
    acceptReport(result);
  }
  useEffect(()=>{
    if (pending) return;
    if (finished && finished!==lastFinished.current && pr && finished.id===watchKey(pr.number) && pr.state==="open")
      acceptReport(finished.report,true);
    lastFinished.current=finished;
    if (prJob && "pr" in prJob.latest && prJob.latest!==report) acceptReport(prJob.latest,true);
    if (ciJob && ciJob.latest!==ci) setCi(ciJob.latest);
  },[pending,prJob?.latest,ciJob?.latest,finished]);
  function watch(latest: CI | Report, n?:number) {
    const id=watchKey(n);
    const job=jobs.find(j=>j.id===id);
    const interval=job?.interval || (latest.auth ? 60000 : 600000);
    const title=p.title+" · "+watchTitle + (n ? (lab?" !":" #")+n : " · "+p.commit.slice(0,8));
    return <div className="watch-controls">
      <label><input type="checkbox" disabled={pending} checked={!!job} onChange={e=>{
        if (!e.target.checked) { stopWatch(id); return; }
        startWatch({id,session:p.sessionId,title,latest,interval,
          onReport:autoReview,onFailure:detail=>signal({project:p.project,trigger:"ci",detail:watchTitle+" "+detail}),
          read:()=>send<CI|Report>(n ? {kind:"inspect",number:n}:{kind:"checks"})});
      }}/> 自动刷新{n ? "并通知审查结果":" CI"}</label>
      <small>{interval/1000} 秒 · {job ? (job.running?"更新中":new Date(job.at).toLocaleTimeString()) : "开启后可切换任务"}</small>
      {job?.error && <small className="warn">{job.error} · 将延迟重试</small>}
    </div>;
  }
  function lookup(n:number) {
    if (body && n !== pr?.number && !confirm("切换 PR 会清空尚未提交的审查意见，继续？")) return;
    void run(() => inspect(n));
  }
  function viewFiles(page:number) {
    if (pr) void run(async () => {
      const result = await send<FileDiff[]>({kind:"files",number:pr.number,sha:pr.head.sha,page});
      setFiles(result); setPage(page);
    });
  }
  const copy = async (text:string) => {
    try { await navigator.clipboard.writeText(text); setNotice("链接已复制"); }
    catch { setError("复制失败，请手动复制 " + text); }
  };
  const pipeline=(sha:string,number?:number)=><CiPanel key={sha+"-"+number} {...target} number={number}
    sha={sha} remote={remote} send={send} locked={locked || p.merging} launch={p.launch}
    lock={value=>{p.setPending(value);p.setWriting(value);}}/>;
  const history = [...(report?.reviews || []), ...(report?.comments || [])];
  const auth = report?.auth ?? overview?.auth ?? ci?.auth;
  return <>
    <div className="remote-line">
      <span>{p.branch || "分离 HEAD"} · {p.commit.slice(0,8)}</span>
      <button className="primary" disabled={locked || !p.branch || p.merging} onClick={() => run(async () => {
        await send({kind:"push"}); setCi(undefined); setNotice("已推送 " + p.commit.slice(0,8) + " 到 " + remote.name + "/" + p.branch);
      }, "推送 " + p.branch + " 的已提交历史至 " + remote.destination + " 同名分支？\n提交 " + p.commit + "\n不包含未提交的修改。")}>
        <ArrowUpFromLine size={14}/>推送当前分支</button>
    </div>
    {p.dirty && <p className="warn">未保存或未提交的修改不会推送。请先在本地变更中提交需要发布的内容。</p>}
    {p.locked && <p className="warn">相关任务正在运行，远端写入暂不可用。</p>}
    {pending && <p role="status">正在处理远端请求…</p>}
    {notice && <p role="status" className="plus">{notice}</p>}
    {error && <p role="alert" className="minus">{error}</p>}
    {!remote.slug ? <p>如需访问私有 GitHub 或 GitLab，请先在企业仓库与账号中配置对应主机。</p> : <>
      <details className="issue-connector">
        <summary>从 {platform} Issue 导入对话草稿</summary>
        <p>只读取当前仓库的单个 Issue。请检查并删除敏感内容，填入对话后仍需手动发送。</p>
        <div className="remote-line">
          <input aria-label="Issue 编号" value={issue} disabled={pending} maxLength={20}
            placeholder={gitee?"如 IA1B2":"如 123"} onChange={e=>{setIssue(e.target.value);setIssueDraft("");}}/>
          <button disabled={pending || !issue.trim()} onClick={()=>run(async()=>{
            const item=await send<IssueSummary>({kind:"issue",number:issue.trim()});
            setIssueDraft(connectorDraft(watchTitle+" #"+item.number,
              item.title+" ("+item.state+")\n"+item.body));
          })}>只读导入</button>
        </div>
        {issueDraft && <>
          <textarea rows={6} aria-label="Issue 草稿" value={issueDraft} onChange={e=>setIssueDraft(e.target.value)}/>
          <button disabled={pending} onClick={()=>{
            if(insertDraft(p.sessionId,issueDraft)){p.close();}
            else setError("请在对应任务打开对话，或手动复制草稿。");
          }}>填入对话</button>
          <button onClick={()=>setIssueDraft("")}>清除草稿</button>
        </>}
      </details>
      <div className="remote-line remote-search">
        <button disabled={pending} onClick={() => run(async () => {
          setCi(undefined);
          const snapshot=await send<CI>({kind:"checks"});
          updateWatch(watchKey(),snapshot); setCi(snapshot);
        })}><RefreshCw size={14}/>查询当前提交 CI</button>
        <button disabled={pending || !p.branch} onClick={() => run(async () => {
          const info = await send<Overview>({kind:"overview"});
          setOverview(info); setBase(v => v || info.base);
          if (!info.items.length) setNotice("当前分支暂无打开的 PR");
          else if (info.items.length === 1 && !body) await inspect(info.items[0].number);
        })}><GitPullRequest size={15}/>查询当前分支 {lab?"MR":"PR"}</button>
        <form onSubmit={e => { e.preventDefault(); lookup(Number(number)); }}>
          <input aria-label="PR 编号" placeholder="PR / MR 编号" inputMode="numeric" value={number} onChange={e=>setNumber(e.target.value)}/>
          <button disabled={pending || !/^[1-9]\d{0,9}$/.test(number)}>查看 PR</button>
        </form>
      </div>
      {pipeline(p.commit)}
      {ci && watch(ci)}
      {ci && <CheckList report={ci} copy={copy} label={"提交 " + p.commit.slice(0,8) + " 的 CI"}/>}
      {overview?.items.map(item => <button className="pr-link" disabled={pending} key={item.number} onClick={()=>lookup(item.number)}>#{item.number} {item.title}</button>)}
      <details className="pr-create">
        <summary>创建 {lab ? "Merge Request" : "Pull Request"}</summary>
        <form onSubmit={e => {
          e.preventDefault();
          void run(async () => {
            const created = await send<Pull>({kind:"create",base:base.trim(),title:title.trim(),body:description,draft});
            setNotice("已创建 PR #" + created.number); setOverview(undefined); setNumber(String(created.number));
            await inspect(created.number);
          }, "将标题和说明发布到 " + watchTitle + "，创建" + (draft ? "草稿 " : "") + "PR？\n" + p.branch + " → " + base.trim() + "\n" + title);
        }}>
          <input aria-label="PR 目标分支" placeholder="目标分支，例如 main" value={base} onChange={e=>setBase(e.target.value)}/>
          <input aria-label="PR 标题" placeholder="PR 标题" value={title} onChange={e=>setTitle(e.target.value)}/>
          <textarea aria-label="PR 说明" rows={4} placeholder="修改内容和测试结果（可选）" value={description} onChange={e=>setDescription(e.target.value)}/>
          <div className="remote-line"><label><input type="checkbox" checked={draft} onChange={e=>setDraft(e.target.checked)}/> 草稿</label>
            <button disabled={locked || !!body || p.merging || !p.branch || !title.trim() || !base.trim() || base.trim()===p.branch}>创建 PR</button></div>
        </form>
      </details>
      {!!body && <small>请先提交或清空下方的审查意见，再创建新 PR。</small>}
      {!remote.account && <small>{platform} · 私有仓库和写入操作需要授权。请{lab?"设置 GITLAB_TOKEN":gitee?"设置 GITEE_TOKEN":"运行 gh auth login 或设置 GH_TOKEN"} 后重启应用。</small>}
      {auth === false && <p className="warn">当前为匿名访问。</p>}
      {pr && report && <article>
        <div className="remote-line">
          <strong>#{pr.number} {pr.title}</strong>
          <button title={lab?"复制 MR 链接":"复制 PR 链接"} onClick={()=>copy(url + pr.number)}><Copy size={14}/></button>
          <button disabled={pending} onClick={()=>lookup(pr.number)}><RefreshCw size={14}/>刷新 {lab?"MR":"PR"} 与 CI</button>
        </div>
        <p>{pr.merged ? "已合并" : pr.state === "closed" ? "已关闭" : pr.draft ? "草稿" : "开放"} · {pr.user.login} · {pr.head.label} → {pr.base.ref} · {pr.head.sha.slice(0,8)}</p>
        {pr.head.sha !== p.commit && <p className="warn">当前审查的是远端 PR，提交与本地 HEAD 不同。</p>}
        {pr.body && <details><summary>PR 说明</summary><p>{pr.body}</p></details>}
        {pr.state==="open" && watch(report,pr.number)}
        {pr.state==="open" && !pr.draft && !pr.merged && (gitee?<small>请在 Gitee 网页端合并</small>:
          <button disabled={locked || p.merging || !!body || !report.auth} onClick={()=>run(async()=>{
            await send({kind:"merge",number:pr.number,sha:pr.head.sha,base:pr.base.ref});
            setNotice("远端已合并 #"+pr.number);setOverview(undefined);await inspect(pr.number);
          },"确认远端合并 "+watchTitle+" #"+pr.number+"？\n"+pr.head.label+" @ "+pr.head.sha+" → "+pr.base.ref+"\n请核对 CI 和审查结果，合并后不会同步本地分支。")}>合并到远端 {pr.base.ref}</button>)}
        {pipeline(pr.head.sha,pr.number)}
        <AuditPanel key={remoteKey(p.sessionId,remote,pr.number)} target={target} fix={p.fix}
          disabled={pending || p.locked || p.merging} setWriting={v=>{p.setPending(v);p.setWriting(v);}}
          pr={{remote,number:pr.number,sha:pr.head.sha,count:pr.changed_files}}
          draft={text=>setBody(previous=>[previous,text].filter(Boolean).join("\n\n"))}/>
        <CheckList report={report} copy={copy} label={lab?"MR 的 CI 检查":"PR 的 CI 检查"}/>
        <div className="remote-line">
          <button disabled={pending || pr.changed_files===0} onClick={()=>viewFiles(1)}>查看文件差异 {pr.changed_files ?? ""}</button>
          {pr.additions!=null && <><b className="plus">+{pr.additions}</b><b className="minus">−{pr.deletions}</b></>}
        </div>
        {files && <>
          {files.map(f=><details key={f.filename}><summary>{f.filename} · {f.status} <b className="plus">+{f.additions}</b> <b className="minus">−{f.deletions}</b></summary>
            <pre>{(f.patch || "平台未提供文本差异，请在 PR 页面查看。").split("\n").map((line,i)=>
              <span key={i} className={line.startsWith("+")?"plus":line.startsWith("-")?"minus":""}>{line + "\n"}</span>)}</pre>
          </details>)}
          {!gitee && (page>1 || files.length===30) && <div className="remote-line">
            <button disabled={pending || page===1} onClick={()=>viewFiles(page-1)}>上一页</button>第 {page} 页
            <button disabled={pending || page>=100 || files.length<30 || (!lab && page*30>=pr.changed_files)} onClick={()=>viewFiles(page+1)}>下一页</button>
          </div>}
        </>}
        <details><summary>已有审查与行评论 · {history.length}</summary>
          {history.map((r,i)=><div className="review-entry" key={i}>
            <strong>{r.user?.login || platform}</strong> · {r.path ? r.path + (r.line ? ":" + r.line : "") : labels[r.state || ""] || r.state}
            {r.commit_id && r.commit_id !== pr.head.sha && " · 较早提交"}
            {r.body && <p>{r.body}</p>}
          </div>)}
        </details>
        <small>检查运行、提交状态、审查和行评论各显示最多 100 条。完整记录可通过 PR 链接查看。</small>
        {pr.state==="open" && <>
          <h4>提交代码审查</h4>
          {outdated && <label className="warn"><input type="checkbox" checked={false} onChange={()=>setOutdated(false)}/> PR 有新提交，我已核对新版本和旧版审查草稿</label>}
          {approval && <p>批准将单独提交。若有审查意见，请先作为评论发布。</p>}
          <textarea rows={4} aria-label="审查意见" placeholder="填写对当前 PR 版本的审查意见" value={body} disabled={pending} onChange={e=>setBody(e.target.value)}/>
          <div className="remote-line">
            <select disabled={pending} aria-label="审查结论" value={event} onChange={e=>setEvent(e.target.value as keyof typeof events)}>
              {Object.entries(reviewLabels).map(([key,label])=><option key={key} value={key}>{label}</option>)}
            </select>
            <button className="primary" disabled={locked || outdated || !report.auth || (approval ? !!body.trim() : !body.trim())} onClick={()=>run(async()=>{
              await send({kind:"review",number:pr.number,sha:pr.head.sha,event,body});
              setBody(""); setEvent("COMMENT"); setNotice("审查已发布"); await inspect(pr.number);
            }, "向 " + watchTitle + " #" + pr.number + " 发布审查？\n" + reviewLabels[event] + " · " + pr.head.sha.slice(0,8) + "\n" + body)}>提交审查</button>
          </div>
        </>}
      </article>}
    </>}
  </>;
}

export type CI = Pick<Report,"checks"|"statuses"|"warnings"|"auth">;

function CheckList({report,copy,label}:{report: CI; copy:(url:string)=>void; label:string}) {
  const checks = [
    ...(report?.checks?.check_runs || []).map(r => ({name:r.name,status:r.conclusion || r.status,url:r.html_url,description:""})),
    ...(report?.statuses?.statuses || []).map(r => ({name:r.context,status:r.state,url:r.target_url,description:r.description}))
  ];
  return <div>
        {report.warnings.map(s=><p className="warn" key={s}>{s}</p>)}
        <h4>{label} · {checks.length}</h4>
        {checks.length===0 && <p>未获取到检查记录，无法确认是否通过。</p>}
        {checks.map((c,i)=><div key={i} className="remote-line ci-row">
          <span title={c.description}>{c.name}</span>
          <b className={c.status==="success"?"plus":/failure|error|timed_out|cancelled/.test(c.status)?"minus":"warn"}>{labels[c.status] || c.status}</b>
          {c.url && /^https:\/\//.test(c.url) && <button title="复制检查链接" onClick={()=>copy(c.url)}><Copy size={13}/></button>}
        </div>)}
    {((report.checks?.total_count || 0) > 100 || (report.statuses?.total_count || 0)>100) &&
      <small>检查运行和提交状态各显示前 100 条。</small>}
  </div>;
}
