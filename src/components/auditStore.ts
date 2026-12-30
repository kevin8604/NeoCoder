import { invoke } from "@tauri-apps/api/core";
import { parseReview, prepare, type Excerpt, type Issue, type Patch, type Repair, type ReviewResult } from "./reviewLogic.ts";
import type { Remote } from "./RemotePanel";
export type Source = {kind:"work"|"commit"|"branch"|"repair"; base?:string} |
  {kind:"remote";remote:Remote;number:number};
export type Snapshot={head:string;version:string;root:string;files:Patch[];omitted:number};
export type Target={sessionId:string;project:string};
export type Audit = {
  source:Source; status:"loading"|"error"|"done"; message?:string; result?:ReviewResult;
  excerpts?:Excerpt[]; head?:string; version?:string; root?:string; omitted?:number;
};
export type Fix = (audit:Audit,issue:Issue)=>Promise<void>;
let state:Record<string,Audit>={};
const listeners=new Set<()=>void>();
export const audits=()=>state;
export function auditLabel(report:Audit) {
  if(report.status==="loading")return "审查中";
  if(!report.result)return "审查提示";
  if(report.source.kind==="repair")return {fixed:"已修复",unresolved:"仍存在",uncertain:"待核实"}[report.result.resolution];
  if(report.result.issues.length)return "AI "+report.result.issues.length+" 项";
  return report.omitted || report.result.rejected?"部分审查":"已审查";
}
export function listenAudits(fn:()=>void) {listeners.add(fn);return ()=>{listeners.delete(fn);};}
function publish(key:string,value:Audit) {
  state={...state,[key]:value};
  listeners.forEach(fn=>fn());
}
const timers=new Map<string,ReturnType<typeof setTimeout>>();
const subscriptions=new Set<string>();
export function clearAudits(id:string) {
  clearTimeout(timers.get(id));timers.delete(id);
  state={...state};
  for(const k of Object.keys(state))if(k===id || k.startsWith(id+"|"))delete state[k];
  for(const k of subscriptions)if(k.startsWith(id+"|"))subscriptions.delete(k);
  listeners.forEach(fn=>fn());
}
export const remoteKey=(id:string,r:Remote,n:number)=>id+"|"+JSON.stringify([r.name,r.destination,r.account,n]);
export function subscribePR(key:string,enabled?:boolean) {
  if(enabled===true)subscriptions.add(key);
  if(enabled===false)subscriptions.delete(key);
  return subscriptions.has(key);
}

let chain=Promise.resolve();
function run(key:string,source:Source,load:()=>Promise<Snapshot>,previous?:Issue,head?:string) {
  const request:Audit={source,status:"loading",head};
  publish(key,request);
  // Serialize model requests and skip superseded saves before spending tokens.
  chain=chain.then(async()=>{
    if(state[key]!==request)return;
    try {
      const snapshot=await load();
      if(state[key]!==request)return;
      const {excerpts,omitted}=prepare(snapshot.files,36000,!!previous);
      if(!excerpts.length)throw Error(previous?"没有可复审的文本变更，无法确认原问题已解决。":"未找到可审查的新增文本行。请检查范围、跟踪状态和文件大小。");
      const input=JSON.stringify({previous,files:excerpts.map(({path,lines})=>({path,lines}))});
      const result=parseReview(await invoke<string>("analyze_changes",{input}),excerpts);
      if(state[key]!==request)return;
      const skipped=omitted+snapshot.omitted;
      if((skipped || (previous && !excerpts.some(e=>e.path===previous.path))) && result.resolution==="fixed")result.resolution="uncertain";
      publish(key,{source,status:"done",head:snapshot.head,root:snapshot.root,
        version:snapshot.version,excerpts,omitted:skipped,result});
    } catch(e) {
      if(state[key]===request)publish(key,{source,status:"error",message:e instanceof Error?e.message:String(e),head});
    }
  });
  return chain;
}
export function localAudit(target:Target,source:Source,previous?:Issue) {
  clearTimeout(timers.get(target.sessionId));
  return run(target.sessionId,source,()=>invoke<Snapshot>("review_snapshot",{...target,source}),previous);
}
export function onSaved(target:Target) {
  clearTimeout(timers.get(target.sessionId));
  timers.set(target.sessionId,setTimeout(()=>void localAudit(target,{kind:"work"}),1200));
}
export function recheck(target:Target,repair:Repair) {
  return localAudit(target,{kind:"repair",base:repair.base},repair.issue);
}
export function auditPR(target:Target,remote:Remote,number:number,sha:string,count:number,automatic=false) {
  const key=remoteKey(target.sessionId,remote,number);
  if(automatic && (!subscriptions.has(key) || state[key]?.head===sha))return;
  return run(key,{kind:"remote",remote,number},async()=>{
    const files:Patch[]=[];
    let more=false;
    for(let page=1;page<=3;page++) {
      const list=await invoke<Patch[]>("task_remote_action",{...target,request:{remote,branch:"",commit:sha,
        action:{kind:"files",number,sha,page}}});
      files.push(...list);
      more=remote.provider!=="gitee" && list.length===30;
      if(!more || (count>0 && remote.provider!=="gitlab" && files.length>=count)) break;
    }
    return {files,head:sha,version:sha,root:"",omitted:Math.max(0,(count || 0)-files.length,more && (remote.provider==="gitlab" || !count)?1:0)};
  },undefined,sha);
}
