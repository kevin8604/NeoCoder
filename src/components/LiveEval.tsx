import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getSettings } from "../hooks/useTauri";
import { summarize, type Result } from "./liveReport";
import smoke from "../../headless/fixtures/smoke.jsonl?raw";

type Report = ReturnType<typeof summarize> & {
  provider:string, endpoint:string|null, created:string, count:number, limit:number, budget:number, rows:Result[]
};

function download(report:Report){
  const url=URL.createObjectURL(new Blob([JSON.stringify(report,null,2)],{type:"application/json"}));
  const link=document.createElement("a");
  link.download="neocoder-eval-"+Date.now()+".json";
  link.href=url;
  link.click();
  setTimeout(()=>URL.revokeObjectURL(url),1000);
}

export default function LiveEval({blocked}:{blocked:boolean}){
  const [fixtures,setFixtures]=useState(smoke);
  const [limit,setLimit]=useState(128);
  const [budget,setBudget]=useState(256);
  const [candidate,setCandidate]=useState("");
  const [busy,setBusy]=useState(false);
  const [runId,setRunId]=useState("");
  const [error,setError]=useState("");
  const [report,setReport]=useState<Report>();
  const count=fixtures.split("\n").filter(line=>line.trim()).length;
  const second=candidate.trim();
  const requests=count*(second?2:1);
  const reserve=requests*limit;

  async function evaluate(){
    if(busy || blocked)return;
    setBusy(true);setError("");
    try{
      const settings=await getSettings();
      if(!settings)throw Error("请在桌面应用中配置模型");
      const {llm_provider:provider,chat_model:model}=settings;
      const endpoint=(provider==="ollama"?settings.local_model?.base_url:
        provider==="openai"?settings.openai_chat_base_url:undefined)?.trim() || null;
      if(second && second===model.trim())throw Error("候选模型与当前模型相同");
      const models=second?[model,second]:[model];
      if(!confirm("向 "+provider+"（"+(endpoint||"默认端点")+"）发送测试提示？\n"+
        models.join(" 和 ")+"，共 "+requests+" 次请求，最多 "+reserve+" 个输出 Token。\n输入另计，可能产生费用。结果不会应用到调优配置。"))return;
      const id=crypto.randomUUID();
      setRunId(id);
      setReport(undefined);
      const rows=await invoke<Result[]>("run_live_eval",{request:{
        provider,endpoint,model,candidate:second||null,run_id:id,confirmed:true,fixtures,max_tokens:limit,max_calls:requests,budget
      }});
      setReport({provider,endpoint,count,limit,budget,rows,created:new Date().toISOString(),...summarize(rows,models,count)});
    }catch(e){setError(String(e));}finally{setBusy(false);setRunId("");}
  }
  return <details className="live-eval">
    <summary>真实模型评估{busy?" · 运行中":""}</summary>
    <p>每行一个 JSON，最多 10 条。按 exact、contains 和 forbidden 评分。只发送用例提示，不调用工具。模拟评测和自动调优不会触发真实请求。</p>
    <form onSubmit={e=>{e.preventDefault();void evaluate();}}>
      <textarea required aria-label="真实评估用例 JSONL" rows={5} disabled={busy} value={fixtures}
        spellCheck={false} onChange={e=>setFixtures(e.target.value)}/>
      <label>同端点候选模型 <input disabled={busy} value={candidate} maxLength={256}
        placeholder="留空只评估当前模型" onChange={e=>setCandidate(e.target.value)}/></label>
      <label>单次输出上限 <input type="number" required min={1} max={4096} disabled={busy} value={limit} onChange={e=>setLimit(+e.target.value)}/></label>
      <label>总输出预算 <input type="number" required min={1} max={81920} disabled={busy} value={budget} onChange={e=>setBudget(+e.target.value)}/></label>
      <p>{requests} 次请求 · 预留 {reserve} / {budget} 输出 Token。{reserve>budget?"预算不足。":"输入和实际计费以服务商为准。"}</p>
      <button className="eval-btn eval-btn-primary" disabled={busy || blocked || count<1 || count>10 || reserve>budget}>{second?"运行模型对比":"运行真实评估"}</button>
      {runId && <button type="button" className="eval-btn" onClick={()=>invoke("cancel_live_eval",{runId}).catch(e=>setError(String(e)))}>停止评估</button>}
    </form>
    {error && <p role="alert">{error}</p>}
    {report && <div role="status">
      {report.summaries.map(s=><p key={s.model}><strong>{s.model}</strong> · {s.passed}/{s.completed} 通过 · {s.interrupted} 中断 · {s.skipped} 未执行
        {s.averageMs!=null && <> · 平均 {s.averageMs} ms · 输出 {s.tokens??"未报告"} Token</>}</p>)}
      {report.summaries.length===2 && <p>已配对 {report.paired}/{report.count} · 候选改善 {report.improved.join("、")||"无"} · 回退 {report.regressed.join("、")||"无"}</p>}
      <button className="eval-btn" onClick={()=>download(report)}>导出 JSON（含模型回答）</button>
      {report.rows.map(r=><details key={JSON.stringify([r.model,r.id])}>
        <summary>{r.id} · {r.model} · {r.error || (r.passed?"通过":"未通过")} {r.answer && "· "+r.answer.elapsed_ms+" ms"}</summary>
        {r.answer && <><p>首字 {r.answer.first_token_ms} ms · 输出 {r.answer.output_tokens ?? "未报告"} Token</p>
          <pre>{r.answer.text}</pre></>}
        {r.failures?.join("、")}
      </details>)}
    </div>}
  </details>;
}
