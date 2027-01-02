import { History, ConflictEditor } from "./GitTools";
import type { Launch } from "./operations";
import {signal} from "./workflowStore";
import AuditPanel from "./AuditPanel";
import { localAudit, type Fix } from "./auditStore";
import type { Repair } from "./reviewLogic";
import { getAutoReviewSettings } from "../hooks/useTauri";
import { useEffect, useRef, useState } from "react";
import RemotePanel from "./RemotePanel";
import { invoke } from "@tauri-apps/api/core";
import { Archive, GitBranch, GitMerge, RefreshCw, X } from "lucide-react";

type Change = { path: string; status: string; added: number | null; removed: number | null; conflict: boolean };
type Summary = {
  heads: { source: string; target: string; branch: string; merging: string | null };
  name: string; root: string; files: Change[]; changes: Change[]; commits: string;
  ahead: number; behind: number; blocked: string | null; staged: string | null;
};
type Props = {
  launch?:Launch; id: string; project: string; title: string; isolated: boolean; locked: boolean; dirty: boolean;
  close: () => void; refresh: () => void; archive?: () => void; open?: (path: string,line?:number) => void; fix?:Fix; repair?:Repair;
};

export default function DeliveryPanel(p: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [data, setData] = useState<Summary>();
  const [remote,setRemote] = useState(false);
  const [writing, setWriting] = useState(false);
  const [pending, setPending] = useState(true);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [message, setMessage] = useState("");
  const [patch, setPatch] = useState<{ path: string; kind: string; text: string }>();
  const args = { sessionId: p.id, project: p.project };
  const request = useRef(0);
  async function load() {
    const n = ++request.current;
    setPending(true);
    setPatch(undefined);
    try {
      const next = await invoke<Summary>("task_delivery", args);
      if (request.current === n) setData(next);
    } catch (e) {
      if (request.current === n) { setData(undefined); setError(String(e)); }
    } finally { if (request.current === n) setPending(false); }
  }
  useEffect(() => {
    const el = dialog.current!;
    el.showModal();
    void load();
    return () => { request.current++; el.close(); };
  }, []);

  const h = data?.heads;
  const merging = !!h?.merging;
  const conflicts = data?.changes.filter(c => c.conflict) || [];
  const disabled = pending || writing || p.locked || p.dirty;
  async function apply(action: string, value = "") {
    if (!data || disabled) return;
    if (["ours", "theirs"].includes(action) && !confirm("将整份文件替换为" + (action === "ours" ? "任务" : "目标") + "版本并暂存，包括对应的文件删除。已手动编辑的内容会丢失。继续？")) return;
    if (action === "abort" && !confirm("中止任务目录中的合并？本次冲突处理所做的修改会丢失。")) return;
    if (["merge","continue"].includes(action) && !confirm("将任务合并到项目当前分支 " + data.heads.branch + "？如有分歧，会先在任务分支合并目标提交。不会推送到远端。")) return;
    setPending(true);
    setWriting(true);
    setError("");
    setNotice("");
    try {
      const result = await invoke<string>("apply_task_delivery", {
        ...args, request: { heads: data.heads, staged: data.staged, action, value }
      });
      setNotice(result);
      if (action === "commit") {
        signal({trigger:"commit",sessionId:p.id,project:p.project,detail:value});
        setMessage("");
        if((await getAutoReviewSettings())?.on_commit)void localAudit(args,{kind:"commit"});
      }
    } catch (e) { setError(String(e)); }
    finally { p.refresh(); await load(); setWriting(false); }
  }
  async function preview(path: string, kind: string) {
    if (patch?.path === path && patch.kind === kind) { setPatch(undefined); return; }
    setPending(true);
    setError("");
    try {
      const text = await invoke<string>("task_patch", { ...args, path, kind });
      setPatch({ path, kind, text });
    } catch (e) { setError(String(e)); }
    finally { setPending(false); }
  }

  function row(c: Change, branch: boolean) {
    const staged = !branch && !c.conflict && ![" ", "?"].includes(c.status[0]);
    const label = c.conflict ? "冲突" : c.status === "??" ? "未跟踪" : staged ?
      (c.status[1] === " " ? "已暂存" : "部分暂存") : "未暂存";
    const kind = branch ? "branch" : staged && c.status[1] === " " ? "staged" : "working";
    const selected = patch?.path === c.path && branch === (patch.kind === "branch");
    return <div className="delivery-file" key={c.path}>
      <div>
        <button className="file-label" disabled={pending} onClick={() => preview(c.path, kind)} title={c.path}>
          {!branch && <code title={c.status}>{label}</code>}<span>{c.path}</span>
        </button>
        {branch ? c.added === null ? <small>二进制</small> :
          <><b className="plus">+{c.added}</b><b className="minus">−{c.removed}</b></> :
          <>
            {p.open && <button disabled={pending || writing} onClick={() => { p.close(); p.open?.(data!.root + "/" + c.path); }}>打开</button>}
            {p.isolated && (c.conflict ? merging && <>
              <button disabled={disabled} onClick={() => apply("ours", c.path)}>采用任务</button>
              <button disabled={disabled} onClick={() => apply("theirs", c.path)}>采用目标</button>
              <button disabled={disabled} onClick={() => apply("resolved", c.path)}>标记已解决</button>
            </> : <>
              {staged && <button disabled={pending} onClick={() => preview(c.path, "staged")}>查看暂存</button>}
              {staged && <button disabled={disabled} onClick={() => apply("unstage", c.path)}>取消暂存</button>}
              {c.status[1] !== " " && <button disabled={disabled} onClick={() => apply("stage", c.path)}>暂存</button>}
            </>)}
          </>}
      </div>
      {p.isolated && merging && c.conflict && ["UU","AA"].includes(c.status) && <ConflictEditor target={args} path={c.path} heads={h!}
        disabled={disabled} lock={setWriting} refresh={async()=>{p.refresh();await load();}}/>}
      {selected && patch && <pre>{(patch.text || "没有文本差异").split("\n").map((line,i) =>
        <span className={line.startsWith("+") ? "plus" : line.startsWith("-") ? "minus" : ""} key={i}>{line + "\n"}</span>)}</pre>}
    </div>;
  }
  const reason = p.locked ? "相关任务正在运行，完成后请刷新。" : p.dirty ? "请先保存编辑器中未保存的修改。" :
    data?.blocked || (data?.changes.length && !merging ? "请先提交或处理任务目录的所有修改。" : "");
  return <dialog className="delivery" ref={dialog} aria-label="任务变更" onCancel={e => { e.preventDefault(); if (!writing) p.close(); }}>
    <header><GitMerge size={18}/><strong>任务变更 · Git 与 PR</strong><span>{p.title}</span>
      <button disabled={pending || writing} aria-pressed={!remote} onClick={()=>setRemote(false)}>本地</button>
      {p.launch && p.fix && <button disabled={pending || writing || !data} aria-pressed={remote} onClick={()=>setRemote(true)}>远端与 PR</button>}
      {!remote && <button disabled={pending || writing} title="刷新" onClick={() => { setError(""); setNotice(""); void load(); }}><RefreshCw size={16} className={pending ? "spin" : ""}/></button>}
      <button disabled={writing} title="关闭" onClick={p.close}><X size={17}/></button>
    </header>
    {remote && p.launch && p.fix && data && h && <section>
      <RemotePanel close={p.close} launch={p.launch} {...args} fix={p.fix} branch={data.name} commit={h.source} base={h.branch} title={p.title}
        locked={p.locked} merging={merging} dirty={p.dirty || !!data.changes.length} setWriting={setWriting}/>
    </section>}
    <section hidden={remote}>
      {error && <p role="alert" className="minus">{error}</p>}
      {notice && !error && <p role="status" className="plus">{notice}</p>}
      <History target={args}/>
      {p.fix && <AuditPanel target={args} isolated={p.isolated} repair={p.repair} fix={p.fix}
        disabled={disabled || merging} setWriting={setWriting} open={(path,line)=>{p.close();p.open?.(path,line);}}/>}
      {data && h && <>
        <div className="delivery-ref"><GitBranch size={15}/><strong>{data.name || "HEAD"}</strong><code>{h.source.slice(0,8)}</code>
          {p.isolated && <>→ <strong>{h.branch || "HEAD"}</strong><code>{h.target.slice(0,8)}</code></>}
        </div>
        {p.isolated ? <>
          <div className="delivery-stats">
            <span>领先 {data.ahead} · 落后 {data.behind}</span>
            <span>{data.files.length} 个文件</span>
            <b className="plus">+{data.files.reduce((n,c) => n + (c.added || 0),0)}</b>
            <b className="minus">−{data.files.reduce((n,c) => n + (c.removed || 0),0)}</b>
          </div>
          {data.commits && <details><summary>任务独有提交（最近 30 条）</summary><pre>{data.commits}</pre></details>}
          {!!data.files.length && <details open={!merging}><summary>分支对比 · 自共同祖先以来的已提交变更</summary>
            {data.files.map(c => row(c,true))}</details>}
          {!data.ahead && !merging && <p>任务分支没有待合并的提交。</p>}
          {merging && <p className="warn">合并进行中 · {conflicts.length} 个冲突。可选择整份文件版本，或打开文件编辑并保存后标记已解决。</p>}
        </> : <p>共享项目目录 · 列出仓库内全部未提交变更，可能包含其他任务的修改。独立任务支持分支对比和合并。</p>}
        <h4>工作目录 · {data.changes.length} 个文件</h4>
        {!data.changes.length && <p>工作目录干净</p>}
        {data.changes.map(c => row(c,false))}
        {p.isolated && !merging && !!data.staged && <form onSubmit={e => { e.preventDefault(); void apply("commit",message); }}>
          <input placeholder="输入提交说明" aria-label="提交说明" value={message} onChange={e => setMessage(e.target.value)}/>
          <button disabled={disabled || !message.trim()}>提交全部暂存内容</button>
        </form>}
      </>}
      {!data && pending && <p>正在读取 Git 变更…</p>}
    </section>
    {!remote && <footer>
      {p.archive && <button disabled={pending || writing || p.locked || merging} onClick={p.archive}><Archive size={15}/>归档</button>}
      <span className="warn">{writing ? "正在更新 Git 状态…" : p.isolated && reason}</span>
      {p.isolated && data && (merging ?
        <><button disabled={disabled} onClick={() => apply("abort")}>中止合并</button>
          <button className="primary" disabled={disabled || !!reason || !!conflicts.length} onClick={() => apply("continue")}>继续合并</button></> :
        <button className="primary" disabled={disabled || !!reason || !data.ahead} onClick={() => apply("merge")}><GitMerge size={15}/>合并到项目</button>)}
    </footer>}
  </dialog>;
}
