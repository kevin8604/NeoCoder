import type { CI, Report, Review } from "./RemotePanel";

type Snapshot = Report | CI;
type Job = {
  id: string; session: string; title: string; latest: Snapshot; at: number;
  failedVersion?:string;
  onFailure?:(detail:string)=>void; onReport?:(report:Report)=>void; read: () => Promise<Snapshot>; interval: number; error?: string; failures: number;
  timer?: ReturnType<typeof setTimeout>; revision: number; running: boolean;
};
type Alert = { id: number; title: string; text: string; time: number };
const jobs = new Map<string, Job>();
const listeners = new Set<() => void>();
let serial = 0;
let view = { finished: undefined as {id:string; report:Report}|undefined, jobs: [] as Job[], alerts: [] as Alert[], unread: 0 };
export function subscribe(fn: () => void) {
  listeners.add(fn);
  return () => { listeners.delete(fn); };
}
export const currentWatch = () => view;
function publish() {
  view = { ...view, jobs: Array.from(jobs.values(), j => ({...j})) };
  listeners.forEach(fn => fn());
}

function notify(job: Job, text: string) {
  const alert = {id: ++serial, title: job.title, time: Date.now(), text};
  view = {...view,alerts:[alert,...view.alerts].slice(0,50),unread:Math.min(view.unread + 1,50)};
}

export function markRead(clear = false) {
  view={...view,alerts:clear?[]:view.alerts,unread:0};
  publish();
}

const key = (item:Review) => JSON.stringify([item.id ?? item.path, item.user?.login, item.state, item.line, item.body]);
const names: Record<string,string> = { APPROVED:"已批准", CHANGES_REQUESTED:"要求修改", DISMISSED:"审查已撤销", COMMENTED:"新增评论" };
export function ciState(data: Snapshot) {
  const states = [...(data.checks?.check_runs || []).map(c=>c.conclusion || c.status), ...(data.statuses?.statuses || []).map(c=>c.state)];
  if (!states.length) return "";
  if (states.some(s=>["failed","failure","error","timed_out","cancelled","canceled","action_required"].includes(s))) return "CI 未通过";
  if (states.every(s=>["success","neutral","skipped"].includes(s))) return states.includes("success") ? "CI 通过" : "CI 无需执行";
  return "CI 进行中";
}
export function differences(old: Snapshot, next: Snapshot): string[] {
  const events = new Set<string>();
  if ("pr" in old && "pr" in next) {
    if (next.pr.state !== old.pr.state) events.add(next.pr.merged ? "已合并" : "已关闭");
    if (next.pr.head.sha !== old.pr.head.sha) events.add("有新提交 " + next.pr.head.sha.slice(0,8));
    for (const group of ["reviews","comments"] as const) {
      if (!old[group] || !next[group]) continue;
      const before = new Set(old[group].map(key));
      for (const item of next[group]) {
        if (!before.has(key(item)) && item.state!=="PENDING") {
          events.add((item.user?.login || "审查者") + " · " + (names[item.state || ""] || "新增评论"));
        }
      }
      if (!next.warnings.length) {
        const approved = new Set(next[group].filter(row=>row.state==="APPROVED").map(row=>row.user?.login));
        for (const item of old[group]) {
          if (item.state==="APPROVED" && typeof item.id==="string" && !approved.has(item.user?.login))
            events.add(item.user.login + " · 批准已失效");
        }
      }
    }
  }
  const ci = ciState(next);
  if (!next.warnings.some(w=>/检查|提交状态|CI/.test(w)) && ci && ci !== ciState(old)) events.add(ci);
  return [...events];
}

function schedule(job:Job) {
  clearTimeout(job.timer);
  if (job.running || jobs.get(job.id)!==job) return;
  const delay = Math.min(job.interval * 2 ** Math.min(job.failures,4), 30*60_000);
  job.timer = setTimeout(() => void poll(job.id), delay);
}
export function updateWatch(id:string, result:Snapshot) {
  const job=jobs.get(id);
  if (!job) return;
  job.revision++;
  job.at=Date.now();
  // Preserve the last known review set on partial API failures. A missing
  // permission or a transient error must not create a new round of approvals.
  if ("pr" in result && "pr" in job.latest && result.warnings.length) {
    const previous=job.latest;
    result={...result, reviews:result.warnings.some(w=>/批准状态|reviews/.test(w)) ? previous.reviews : result.reviews,
      comments:result.warnings.some(w=>/评论|comments/.test(w)) ? previous.comments : result.comments};
  }
  const changes=differences(job.latest,result);
  if (changes.length) notify(job,changes.join("，"));
  job.error=result.warnings.join("；") || undefined;
  job.failures=job.error ? job.failures+1 : 0;
  if(!result.warnings.some(w=>/检查|提交状态|CI/.test(w))){
    const version="pr" in result?result.pr.head.sha:job.id;
    const status=ciState(result);
    if(status==="CI 未通过" && job.failedVersion!==version){
      job.failedVersion=version;
      job.onFailure?.("pr" in result?"PR #"+result.pr.number+" "+version:job.title);
    }else if(status && status!=="CI 未通过")job.failedVersion=undefined;
  }
  job.latest=result;
  if("pr" in result)job.onReport?.(result);
  if ("pr" in result && (result.pr.state==="closed" || result.pr.merged)) {
    view={...view,finished:{id,report:result}};
    stopWatch(id);
  }
  else { schedule(job); publish(); }
}
export async function poll(id:string) {
  const job=jobs.get(id);
  if (!job || job.running) return;
  clearTimeout(job.timer);
  job.running=true;
  const rev=job.revision;
  publish();
  try {
    const result=await job.read();
    if (jobs.get(id)===job && job.revision===rev) updateWatch(id,result);
  } catch (err) {
    if (jobs.get(id)===job && job.revision===rev) {
      job.error=String(err);
      if (++job.failures===1) notify(job,"刷新失败，稍后重试");
    }
  } finally {
    job.running=false;
    schedule(job);
    publish();
  }
}
export function startWatch(input:Pick<Job,"id"|"session"|"title"|"latest"|"read"|"interval"|"onReport"|"onFailure">) {
  clearTimeout(jobs.get(input.id)?.timer);
  if (view.finished?.id===input.id) view={...view,finished:undefined};
  const failedVersion=ciState(input.latest)==="CI 未通过"?("pr" in input.latest?input.latest.pr.head.sha:input.id):undefined;
  const job = {...input,failedVersion, at:Date.now(), failures:0, revision:0, running:false};
  jobs.set(job.id,job);
  schedule(job);
  publish();
}
export function stopWatch(id:string) {
  clearTimeout(jobs.get(id)?.timer);
  jobs.delete(id);
  publish();
}
export function stopSession(session:string) {
  for (const job of jobs.values()) if (job.session===session) stopWatch(job.id);
}
