import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getSettings } from "../hooks/useTauri";
import smoke from "../../headless/fixtures/smoke.jsonl?raw";

type Result={id:string;passed:boolean;failures?:string[];error?:string;
  answer?:{text:string;elapsed_ms:number;first_token_ms:number;output_tokens?:number}};
export default function LiveEval({blocked}:{blocked:boolean}){
  const [fixtures,setFixtures]=useState(smoke);
  const [limit,setLimit]=useState(128);
  const [budget,setBudget]=useState(256);
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState("");
  const [report,setReport]=useState<{model:string;rows:Result[];count:number}>();
  const count=fixtures.split("\n").filter(line=>line.trim()).length;
  const reserve=count*limit;
  async function evaluate(){
    setBusy(true);setError("");
    try{
      const settings=await getSettings();
      if(!settings)throw Error("请在桌面应用中配置模型");
      const {llm_provider:provider,chat_model:model}=settings;
      if(!confirm("向 "+provider+" / "+model+" 发送 "+count+" 条测试提示？\n最多请求 "+reserve+" 个输出 Token，输入另计。真实调用可能产生费用，测试结果不会应用到调优配置。"))return;
      setReport(undefined);
      const rows=await invoke<Result[]>("run_live_eval",{request:{provider,model,confirmed:true,fixtures,max_tokens:limit,max_calls:count,budget}});
      setReport({model,rows,count});
    }catch(e){setError(String(e));}finally{setBusy(false);}
  }
  return <details className="live-eval">
    <summary>真实模型评估{busy?" · 运行中":""}</summary>
    <p>逐行填写 JSON，最多 10 条。按 exact、contains 和 forbidden 评分。只发送提示，不执行工具。模拟评测与自动调优不会触发这里的调用。</p>
    <form onSubmit={e=>{e.preventDefault();void evaluate();}}>
      <textarea required aria-label="真实评估用例 JSONL" rows={5} disabled={busy} value={fixtures}
        spellCheck={false} onChange={e=>setFixtures(e.target.value)}/>
      <label>单次输出上限 <input type="number" required min={1} max={4096} disabled={busy} value={limit} onChange={e=>setLimit(+e.target.value)}/></label>
      <label>总输出预算 <input type="number" required min={1} max={40960} disabled={busy} value={budget} onChange={e=>setBudget(+e.target.value)}/></label>
      <p>{count} 次请求 · 预留 {reserve} / {budget} 输出 Token。{reserve>budget?"预算不足。":"输入和实际计费以服务商为准。"}</p>
      <button className="eval-btn eval-btn-primary" disabled={busy || blocked || count<1 || count>10 || reserve>budget}>运行真实评估</button>
    </form>
    {error && <p role="alert">{error}</p>}
    {report && <div role="status">
      <p>上次结果 · {report.model} · {report.rows.filter(r=>r.passed).length}/{report.count} 通过 · {report.count-report.rows.length} 未执行</p>
      {report.rows.map(r=><details key={r.id}>
        <summary>{r.id} · {r.error || (r.passed?"通过":"未通过")} {r.answer && "· "+r.answer.elapsed_ms+" ms"}</summary>
        {r.answer && <><p>首字 {r.answer.first_token_ms} ms · 输出 {r.answer.output_tokens ?? "未报告"} Token</p>
          <pre>{r.answer.text}</pre></>}
        {r.failures?.join("、")}
      </details>)}
    </div>}
  </details>;
}
