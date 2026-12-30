import type {Context} from "./operations";
import type { Repair } from "./reviewLogic";
import type { sendChatMessage } from "../hooks/useTauri";

export type Payload = Parameters<typeof sendChatMessage>;
export type Options = { priority: number; retries: number; deps: string[] };
export const defaults: Options = {priority: 1, retries: 0, deps: []};
export type Phase = "queued" | "running" | "retry" | "interrupted" | "budget" | "failed" | "done" | "cancelled";
export type Job = Options & {
  id: string; session: string; project: string; root: string; title: string; mode: string;
  model: string; effort: string; args?: Payload; phase: Phase; created: number; started?: number;
  context?:Context; summary?:{key:string;text:string}; output?:string; repair?:Repair; attempts: number; automatic: number; due: number; error: string; ended?: number;
};
export type QueueState = {jobs: Job[]; limit: number; paused: boolean; warning: string};
type Runner = {root:string; run: (job:Job)=>Promise<void>};
export type Storage = { read:()=>Promise<QueueState | undefined>; write:(state:QueueState)=>Promise<void> };
export const pendingJob = (j:Job) => j.phase==="queued" || j.phase==="retry";
export const inFlight = (j:Job) => pendingJob(j) || j.phase==="running";
export const latestJob = (jobs:Job[], session:string) => jobs.find(j=>j.session===session);
export function blockers(j:Job, jobs:Job[]) {
  return j.deps.filter(id=>jobs.find(d=>d.id===id)?.phase!=="done");
}
function pathKey(path:string) {
  const clean=path.replace(/\\/g,"/").replace(/\/+$/,"");
  return /^(?:[A-Za-z]:|\/\/)/.test(clean) ? clean.toLowerCase() : clean;
}
export function collides(a:Job,b:Job) {
  if (a.session===b.session) return true;
  if (a.mode==="ask" || b.mode==="ask") return false;
  const left=pathKey(a.root), right=pathKey(b.root);
  return left===right || (!!left && !!right && (left.startsWith(right+"/") || right.startsWith(left+"/")));
}
export function waitReason(j:Job,jobs:Job[]) {
  const deps=blockers(j,jobs);
  if (deps.length) return deps.some(id=>!jobs.some(d=>d.id===id && inFlight(d)))?"依赖未成功":"等待依赖";
  if (j.phase==="retry" && j.due>Date.now()) return "等待重试";
  if (jobs.some(x=>x.phase==="running" && collides(x,j))) return "目录占用";
  return "排队中";
}
function clamp(n:number, min:number, max:number) {
  return Number.isFinite(n)?Math.max(min,Math.min(max,Math.floor(n))):min;
}

// The UI and dispatcher share priority inheritance, aging and FIFO tie-breaking.
export function queueOrder(jobs:Job[],now=Date.now()) {
  const candidates=jobs.filter(pendingJob).reverse();
  const byId=new Map(jobs.map(j=>[j.id,j]));
  const rank=new Map<string,number>();
  const inherit=(id:string,score:number)=>{
    if((rank.get(id)??-1)>=score)return;
    rank.set(id,score);
    byId.get(id)?.deps.forEach(dep=>inherit(dep,score));
  };
  for(const j of candidates)inherit(j.id,j.priority+Math.max(0,Math.floor((now-j.created)/600000)));
  return candidates.sort((a,b)=>rank.get(b.id)!-rank.get(a.id)!);
}

export class TaskQueue {
  private state:QueueState={jobs:[],limit:3,paused:false,warning:""};
  private listeners=new Set<()=>void>();
  private runners=new Map<string,Runner>();
  private init?:Promise<void>;
  private writes=Promise.resolve();
  private timer?:ReturnType<typeof setTimeout>;
  private ticking=false;
  private storage: Storage;
  constructor(storage:Storage) {this.storage=storage;}
  snapshot=()=>this.state;
  subscribe=(fn:()=>void)=>{this.listeners.add(fn);return ()=>{this.listeners.delete(fn);};};
  private publish() {for(const fn of this.listeners) fn();}
  private save(patch:Partial<QueueState>) {
    const next={...this.state,...patch};
    this.state=next;
    this.publish();
    this.writes=this.writes.then(()=>this.storage.write(next)).catch(()=>{
      this.state={...this.state,warning:"队列无法写入本机存储，当前更改可能无法恢复。请检查磁盘空间。"};
      this.publish();
    });
    return this.writes;
  }
  initialize(live:string[]=[]) {
    this.init??=this.storage.read().then(saved=>{
      if (!saved) return;
      const jobs=saved.jobs.map((j):Job=>{
        if(j.phase==="running" && !live.includes(j.session)) return {...j,phase:"interrupted",error:"应用中断，执行结果未知。请核对已有变更再恢复。"};
        return j;
      });
      // Restored writes always need an explicit resume after application startup.
      return this.save({jobs,limit:clamp(saved.limit,1,12),paused:saved.paused || jobs.some(pendingJob)});
    }).catch(()=>{
      this.state={...this.state,warning:"无法读取任务队列，当前仅在内存中调度。"};
      this.storage={read:async()=>undefined,write:async()=>{}};
      this.publish();
    });
    return this.init;
  }
  bind(session:string,runner:Runner) {
    this.runners.set(session,runner);
    this.tick();
    return ()=>{if(this.runners.get(session)===runner)this.runners.delete(session);};
  }
  private patch(id:string,patch:Partial<Job>) {
    return this.save({jobs:this.state.jobs.map(j=>j.id===id?{...j,...patch}:j)});
  }
  settings(limit:number,paused:boolean){
    this.save({limit:clamp(limit,1,12),paused});this.tick();
  }
  private check(id:string,options:Options) {
    const visited=new Set<string>();
    const visit=(dep:string)=>{
      if(dep===id) throw Error("不能让任务直接或间接依赖自己");
      if(visited.has(dep))return;
      visited.add(dep);
      const job=this.state.jobs.find(j=>j.id===dep);
      if(!job)throw Error("依赖任务已移除，请重新选择");
      job.deps.forEach(visit);
    };
    options.deps.forEach(visit);
    return {priority:clamp(options.priority,0,2),retries:clamp(options.retries,0,3),deps:[...new Set(options.deps)]};
  }
  configure(id:string,options:Options) {
    const job=this.state.jobs.find(j=>j.id===id);
    if(!job || !pendingJob(job))throw Error("只能调整尚未执行的任务");
    if(options.deps.some(dep=>this.state.jobs.some(j=>j.session===job.session && j.id===dep)))
      throw Error("不能依赖同一会话中的其他请求");
    this.patch(id,this.check(id,options));this.tick();
  }
  enqueue(args:Payload,project:string,model:string,effort:string,options=defaults,continuation=false,repair?:Repair,context?:Context) {
    const [session,text,mode]=args;
    const prior=latestJob(this.state.jobs,session);
    if(prior && inFlight(prior))throw Error("此会话已有待处理任务");
    const resume=continuation && prior?.phase==="budget";
    if (resume && prior.args?.[9]) {
      if (mode !== "agent" || args[8] !== prior.root) throw Error("请在原工作区以 Agent 模式继续验证");
      args[9] = prior.args[9];
    }
    const id=resume?prior.id:crypto.randomUUID();
    const config=this.check(id,resume?prior:options);
    if(config.deps.some(dep=>this.state.jobs.some(j=>j.session===session && j.id===dep)))
      throw Error("不能依赖同一会话中的其他请求");
    const root=args[8] || "";
    const job:Job={...config,id,session,context:resume?prior.context:context,repair:resume?prior.repair:repair,title:resume?prior.title:context?(context.role+" · "+context.label).slice(0,80):repair?("修复 · "+repair.issue.title).slice(0,80):text.trim().slice(0,80),project,root,mode,model,effort,args,
      phase:"queued",attempts:resume?prior.attempts:0,automatic:0,due:0,error:"",created:Date.now()};
    const rest=this.state.jobs.filter(j=>j.id!==id).map(j=>j.session===session && j.args?
      {...j,args:undefined,error:"会话已有后续请求，无法重放旧请求"}:j);
    this.save({jobs:[job,...rest]});
    this.tick();
    return id;
  }
  finish(session:string,phase:"done"|"cancelled"|"failed"|"budget"|"interrupted",error="",output="") {
    const j=latestJob(this.state.jobs,session);
    if(j?.phase!=="running")return;
    const transient=/\b(408|429|500|502|503|504)\b|timed? ?out|timeout|network|connection (reset|refused)|temporarily unavailable|超时|网络|限流/i.test(error);
    if(phase==="failed" && !error.startsWith("[VERIFY]") && transient && j.automatic<j.retries){
      this.patch(j.id,{phase:"retry",automatic:j.automatic+1,due:Date.now()+5000*2**j.automatic,error});
    } else {
      this.patch(j.id,{phase,error,output:j.context?.kind==='team'?output.slice(-6000):undefined,ended:Date.now(),args:phase==="done" || phase==="cancelled"?undefined:j.args});
    }
    this.tick();
  }
  retry(id:string) {
    const j=this.state.jobs.find(job=>job.id===id);
    if(!j?.args || !["failed","interrupted","budget"].includes(j.phase)) throw Error("任务无法重试");
    if(latestJob(this.state.jobs,j.session)!==j)throw Error("会话已有更新");
    this.patch(id,{phase:"queued",due:0,error:"",automatic:0,ended:undefined});
    this.tick();
  }
  cancel(id:string) {
    const j=this.state.jobs.find(job=>job.id===id);
    if(!j || j.phase==="running" || j.phase==="done")return;
    this.patch(id,{phase:"cancelled",args:undefined,ended:Date.now(),error:"已取消"});
    this.tick();
  }
  saveTeamSummary(id:string,key:string,text:string) {
    if(this.state.jobs.some(j=>j.id===id && j.context?.kind==="team"))
      this.patch(id,{summary:{key,text:text.slice(0,16000)}});
  }
  claimRecheck(id:string) {
    const job=this.state.jobs.find(j=>j.id===id);
    if(job?.phase!=="done" || !job.repair || job.repair.checked)return false;
    this.patch(id,{repair:{...job.repair,checked:true}});
    return true;
  }
  forget(session?:string) {
    const keep=new Set(this.state.jobs.flatMap(j=>j.deps));
    this.save({jobs:this.state.jobs.filter(j=>inFlight(j) || (!session && (keep.has(j.id)||j.args)) || (session && j.session!==session))
      .map(j=>session ? {...j,deps:j.deps.filter(d=>!this.state.jobs.some(x=>x.session===session && x.id===d && x.phase==="done"))}:j)});
  }
  // Prioritize prerequisites of urgent jobs, age long waits, and keep FIFO ties.
  private tick() {
    if(this.ticking)return;
    this.ticking=true;
    queueMicrotask(()=>{
      this.ticking=false;
      clearTimeout(this.timer);
      const {jobs,paused,limit}=this.state;
      if(paused)return;
      const active=jobs.filter(j=>j.phase==="running");
      if(active.length>=limit)return;
      const now=Date.now();
      const candidates=queueOrder(jobs,now);
      let next=Infinity;
      for(const j of candidates) {
        if(active.length>=limit)break;
        if(blockers(j,jobs).length || active.some(a=>collides(a,j)))continue;
        if(j.due>now){next=Math.min(next,j.due);continue;}
        const runner=this.runners.get(j.session);
        if(!runner)continue;
        if(j.root!==runner.root || !j.args) {
          this.patch(j.id,{phase:"interrupted",error:"工作目录已改变或请求丢失，已停止恢复"});
          continue;
        }
        const run:Job={...j,phase:"running",attempts:j.attempts+1,started:now,error:""};
        active.push(run);
        void this.patch(j.id,run).then(async()=>{
          const bound=this.runners.get(j.session);
          if(!bound || bound.root!==j.root) {
            this.finish(j.session,"interrupted","会话已断开，请恢复任务");return;
          }
          await bound.run(run);
        }).catch(e=>{
          const current=latestJob(this.state.jobs,j.session);
          if(current?.id===run.id && current.attempts===run.attempts)
            this.finish(j.session,"failed",String(e));
        });
      }
      if(next<Infinity)this.timer=setTimeout(()=>this.tick(),Math.max(1,next-Date.now()));
    });
  }
}
