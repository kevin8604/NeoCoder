import { useState } from "react";
import type { Autonomy } from "../hooks/useTauri";

const checks = [
  ["auto","自动检测测试"], ["cargo","cargo test"], ["npm","npm test"],
  ["build","npm run build"], ["pytest","python -m pytest -q"], ["go","go test ./..."],
  ["","仅增强上下文 / 规划"],
];

export function projectMemory(project: string) {
  return "neocoder:project-memory:" + project;
}

type Props = {
  project: string;
  value?: Autonomy;
  apply: (value?: Autonomy) => void;
  close: () => void;
};

export default function AutonomyPanel({project, value, apply, close}: Props) {
  const [teamwork, setTeamwork] = useState(value?.teamwork ?? true);
  const [check, setCheck] = useState<Autonomy["check"]>(value ? value.check : "auto");
  const [repairs, setRepairs] = useState(value?.repairs ?? 1);
  const [notes, setNotes] = useState(() => localStorage.getItem(projectMemory(project)) || "");
  const [error, setError] = useState("");
  function save() {
    try {
      if (notes.trim()) localStorage.setItem(projectMemory(project), notes.trim());
      else localStorage.removeItem(projectMemory(project));
      apply({teamwork, check, repairs: check ? repairs : 0, memory:notes.trim()});
    } catch { setError("无法保存项目记忆，请检查本地存储空间。"); }
  }
  return <section className="autonomy-panel" aria-label="自主任务设置"
    onKeyDown={e=>{e.stopPropagation();if(e.key==="Escape")close();}}>
    <header><strong>自主任务</strong><button onClick={close}>收起</button></header>
    <p>为当前会话的 Agent 任务按需检索代码和压缩旧工具输出。可同时启用 Plan 审批。</p>
    <label><input type="checkbox" checked={teamwork} onChange={e=>setTeamwork(e.target.checked)}/>
      并行规划与验收分析（额外调用两次模型）</label>
    <div>
      <label>验证 <select value={check || ""} onChange={e=>setCheck((e.target.value || null) as Autonomy["check"])}>
        {checks.map(([id,name])=><option key={id} value={id}>{name}</option>)}
      </select></label>
      {check && <label>失败修复 <select value={repairs} onChange={e=>setRepairs(+e.target.value)}>
        {[0,1,2,3].map(n=><option key={n} value={n}>{n} 次</option>)}
      </select></label>}
    </div>
    {check && <p>将在任务目录运行项目脚本，请确认项目可信。每轮限时 180 秒，重复失败时停止。</p>}
    <label>项目长期记忆 · {notes.length}/2000
      <textarea value={notes} maxLength={2000} rows={3} onChange={e=>setNotes(e.target.value)}
        placeholder="例如：接口变更需兼容旧版客户端。留空保存可清除。"/>
    </label>
    <p>保存在本机，启用时随任务发送给模型。请勿填写密钥。项目 {project}</p>
    {error && <p role="alert">{error}</p>}
    <footer>
      {value && <button onClick={()=>apply(undefined)}>关闭自主模式</button>}
      <button onClick={save} disabled={!project}>保存并启用</button>
    </footer>
  </section>;
}
