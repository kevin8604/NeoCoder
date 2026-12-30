import {useEffect,useState,useSyncExternalStore} from "react";
import {invoke} from "@tauri-apps/api/core";
import {getAgents,type AgentDefinition} from "../hooks/useTauri";
import {queue} from "./queueStore";
import {type Job} from "./taskQueue";
import {nextRun,parsePlan,triggers,type Trigger,type Assignment,type Launch,type Rule} from "./operations";
import {download,ImportPack} from "./PackControls";
import {exportRules,parseRules} from "./workspacePacks";
import {importRules,changeRule,fire,getRules,watchRules} from "./workflowStore";

type Props={project:string;launch:Launch;jobs:Job[];select:(id:string)=>void};
const state={queued:"排队",running:"运行中",done:"完成",failed:"失败",cancelled:"取消",interrupted:"中断",budget:"待继续",retry:"重试中"};
function fresh(project:string):Rule{
  return {project,id:crypto.randomUUID(),title:"",trigger:"interval",time:"09:00",minutes:60,timeout:30,prompt:"",enabled:false,next:0};
}
function Automation({project,jobs,select}:Props){
  const rules=useSyncExternalStore(watchRules,getRules).filter(r=>r.project===project);
  const [form,set]=useState(()=>fresh(project)),[error,fail]=useState("");
  function save(rule:Rule){
    if(rule.enabled && !confirm("授权此工作流按设定自动创建独立工作树、调用 Agent 执行任务并消耗模型额度？\n"+rule.title+" · "+triggers[rule.trigger]))return;
    try{
      changeRule(rule.id,{...rule,next:nextRun(rule,Date.now())});fail("");set(fresh(project));
    }catch(e){fail(String(e));}
  }
  return <details className="ops">
    <summary>自动化工作流 · {rules.filter(r=>r.enabled).length} 已启用</summary>
    <p>定时器仅在应用运行且项目选中时检查，错过多次只补一次。保存 Hook 使用已跟踪文件快照，提交 Hook 使用当前任务提交，其余从项目 HEAD 启动。自动化任务不会递归触发成功或失败事件。</p>
    <div className="audit-row">
      <button disabled={!rules.length} onClick={()=>download("neocoder-workflows.json",exportRules(rules))}>导出工作流</button>
      <ImportPack label="导入工作流" apply={text=>{
        const batch=parseRules(text,project);
        if(confirm("导入 "+batch.length+" 条工作流到当前项目？全部默认停用，不覆盖已有规则。"))importRules(batch);
      }}/>
    </div>
    {rules.map(r=>{
      const last=jobs.find(j=>j.context?.group===r.id);
      return <div className="rule" key={r.id}>
        <strong>{r.title} · {triggers[r.trigger]}</strong>
        <small>{r.enabled?(r.next?"下次 "+new Date(r.next).toLocaleString():"监听中"):"已停用"}　{r.last}</small>
        <div className="audit-row">
          <button onClick={()=>save({...r,enabled:!r.enabled})}>{r.enabled?"停用":"启用"}</button>
          <button onClick={()=>set(r)}>编辑</button>
          <button onClick={()=>{if(confirm("立即执行一次 "+r.title+"？"))void fire(r,{project,trigger:r.trigger,detail:"手动运行"},true).catch(e=>fail(String(e)));}}>立即执行</button>
          {last && <button onClick={()=>select(last.session)}>最近任务 · {state[last.phase]}</button>}
          <button onClick={()=>{if(confirm("删除规则？已排队或运行中的任务将保留。")){
            changeRule(r.id);if(form.id===r.id)set(fresh(project));
          }}}>删除</button>
        </div>
      </div>;
    })}
    <form className="hook-form" onSubmit={e=>{e.preventDefault();if(form.title.trim() && form.prompt.trim())save(form);}}>
      <div className="audit-row">
        <input required aria-label="工作流名称" placeholder="工作流名称" maxLength={60} value={form.title} onChange={e=>set({...form,title:e.target.value})}/>
        <select aria-label="工作流触发器" value={form.trigger} onChange={e=>set({...form,trigger:e.target.value as Trigger})}>
          {Object.entries(triggers).map(([k,v])=><option key={k} value={k}>{v}</option>)}
        </select>
        {form.trigger==="interval" && <label>每 <input required type="number" min={1} max={43200} value={form.minutes} onChange={e=>set({...form,minutes:+e.target.value})}/> 分钟</label>}
        {form.trigger==="daily" && <input type="time" required aria-label="每天执行时间" value={form.time} onChange={e=>set({...form,time:e.target.value})}/>}
        <label>超时 <input type="number" required min={1} max={1440} value={form.timeout} onChange={e=>set({...form,timeout:+e.target.value})}/> 分钟</label>
      </div>
      <textarea required rows={3} maxLength={8000} value={form.prompt} aria-label="Hook 指令" placeholder="输入自定义 Agent Hook 指令" onChange={e=>set({...form,prompt:e.target.value})}/>
      <small>{"可用变量 {{project}}、{{event}}、{{detail}}。CI 事件需要开启自动刷新。配置保存在本机，请勿填写凭据。"}</small>
      <div className="audit-row">
        <label><input type="checkbox" checked={form.enabled} onChange={e=>set({...form,enabled:e.target.checked})}/>启用</label>
        <button type="submit">保存工作流</button>
        <button type="button" onClick={()=>set(fresh(project))}>重置</button>
      </div>
    </form>
    {error && <p role="alert">{error}</p>}
  </details>;
}

export default function Workflows(p:Props){
  const [goal,setGoal]=useState(""),[plan,setPlan]=useState<Assignment[]>([{role:"开发",task:""},{role:"测试",task:""}]);
  const [agents,setAgents]=useState<AgentDefinition[]>([]),[message,setMessage]=useState(""),[busy,setBusy]=useState(false);
  useEffect(()=>{void getAgents().then(setAgents);},[]);
  if(!p.project)return <p>打开 Git 项目后可使用多 Agent 协作和自动化工作流。</p>;
  function patch(i:number,value:Partial<Assignment>){setPlan(plan.map((a,n)=>i===n?{...a,...value}:a));}
  async function act(fn:()=>Promise<void>){
    setBusy(true);setMessage("");
    try{await fn();}catch(e){setMessage(String(e));}finally{setBusy(false);}
  }
  async function start(){
    if(!confirm("从当前项目 HEAD 分别创建 "+plan.length+" 个独立工作树并执行任务？未提交内容不复制，结果需人工集成。"))return;
    const group=crypto.randomUUID(),failed:Assignment[]=[],errors:string[]=[];
    for(const a of plan){
      try{
        await p.launch({project:p.project,agent:a.agent,context:{kind:"team",group,role:a.role,label:goal},
          prompt:"协作目标："+goal+"\n你的角色："+a.role+"\n只负责："+a.task+"\n同组分工："+JSON.stringify(plan.map(({role,task})=>({role,task})))+
            "\n成员在不同工作树并行工作。只修改自己负责的文件，勿提交或推送。汇报改动、验证结果、待办和潜在冲突。"});
      }catch(e){failed.push(a);errors.push(a.role+" "+String(e));}
    }
    setMessage("已排队 "+(plan.length-failed.length)+" 项。"+errors.join("；"));
    if(failed.length)setPlan(failed);
    else {setGoal("");setPlan([{role:"开发",task:""},{role:"测试",task:""}]);}
  }
  const teams=new Map<string,Job[]>();
  for(const j of p.jobs){
    if(j.project!==p.project || j.context?.kind!=="team")continue;
    const key=j.context.group;
    teams.set(key,[...(teams.get(key)||[]),j]);
  }
  return <>
    <details className="ops">
      <summary>多 Agent 协作 · {teams.size} 组</summary>
      <p>按角色拆解互不依赖的工作。每位成员独立执行，受队列并发上限约束。</p>
      <textarea rows={2} maxLength={5000} aria-label="协作目标" placeholder="输入目标，AI 拆解或手动分工" value={goal} disabled={busy} onChange={e=>setGoal(e.target.value)}/>
      <div className="audit-row">
        <button disabled={busy || !goal.trim()} onClick={()=>act(async()=>setPlan(parsePlan(await invoke<string>("analyze_changes",{input:goal,purpose:"plan"}))))}>AI 拆解</button>
        <button disabled={busy || plan.length>=6} onClick={()=>setPlan([...plan,{role:"",task:""}])}>添加角色</button>
      </div>
      {plan.map((a,i)=><div className="audit-row" key={i}>
        <input aria-label={"角色 "+(i+1)} placeholder="角色" maxLength={60} disabled={busy} value={a.role} onChange={e=>patch(i,{role:e.target.value})}/>
        <select aria-label={"Agent "+(i+1)} value={a.agent || "orchestrator"} disabled={busy} onChange={e=>patch(i,{agent:e.target.value})}>
          <option value="orchestrator">默认 Agent</option>
          {agents.filter(v=>v.id!=="orchestrator").map(v=><option value={v.id} key={v.id}>{v.name}</option>)}
        </select>
        <textarea rows={2} aria-label={"职责 "+(i+1)} placeholder="任务范围及验收要求" maxLength={5000} value={a.task} disabled={busy} onChange={e=>patch(i,{task:e.target.value})}/>
        <button disabled={busy || plan.length<=2} onClick={()=>setPlan(plan.filter((_,n)=>n!==i))}>移除</button>
      </div>)}
      <button className="primary" disabled={busy || !goal.trim() || plan.some(a=>!a.role.trim() || !a.task.trim())} onClick={()=>act(start)}>并行执行 {plan.length} 项</button>
      <p role="status">{busy?"处理中…":message}</p>
      {[...teams].map(([id,jobs])=>{
        const finished=jobs.every(j=>["done","failed","cancelled"].includes(j.phase));
        const key=id+jobs.map(j=>j.id+":"+j.ended).join("-");
        const summary=jobs[0].summary;
        return <div className="rule" key={id}>
          <strong>{jobs[0].context!.label} · {jobs.filter(j=>j.phase==="done").length}/{jobs.length} 成功</strong>
          {jobs.map(j=><details key={j.id}><summary>{j.context!.role} · {state[j.phase]}</summary>
            <button onClick={()=>p.select(j.session)}>进入会话</button>
            <pre>{j.output || j.error || j.root}</pre></details>)}
          <button disabled={busy || !finished} onClick={()=>act(async()=>{
            const input=JSON.stringify(jobs.map(j=>({role:j.context!.role,status:j.phase,result:j.output || j.error})));
            const summary=await invoke<string>("analyze_changes",{input,purpose:"summary"});
            queue.saveTeamSummary(jobs[0].id,key,summary);
          })}>AI 汇总结果</button>
          {summary?.key===key && <pre>{summary.text}</pre>}
        </div>;
      })}
    </details>
    <Automation {...p}/>
  </>;
}
