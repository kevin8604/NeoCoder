import type {Remote} from "./RemotePanel";
import type {Job} from "./taskQueue";

export type Context={kind:"team"|"hook"|"ci";group:string;role:string;label:string;timeout?:number};
export type Launch=(spec:{project:string;prompt:string;context:Context;agent?:string;
  baseline?:{sessionId:string;head:string;version?:string;source:{kind:"ci"|"work"}|{kind:"remote";remote:Remote;number:number}};
})=>Promise<string>;
export type Assignment={role:string;task:string;agent?:string};
export function parsePlan(raw:string):Assignment[]{
  const list=JSON.parse(raw.trim().replace(/^\x60{3}(?:json)?\s*/i,"").replace(/\s*\x60{3}$/,""));
  if(!Array.isArray(list)||list.length<2||list.length>6||list.some(item=>
    typeof item?.role!=="string" || !item.role.trim() || typeof item.task!=="string" || !item.task.trim()))
    throw Error("拆解结果需包含 2 至 6 个角色及任务，请重试或手动填写");
  return list.map(({role,task})=>({role:role.trim().slice(0,60),task:task.trim().slice(0,5000)}));
}
export function cleanLog(text:string){
  return text.replace(/\x1b\[[0-9;]*[a-z]/gi,"")
    .replace(/((?:token|password|authorization|secret|api[_-]?key)\s*[:=]\s*)(?:Bearer\s+)?[^\s]+/gi,"$1***")
    .replace(/\b(?:gh[pousr]_|github_pat_|glpat-|sk-)[\w-]{8,}/g,"***");
}
export const triggers={interval:"间隔执行",daily:"每天定时",save:"编辑器保存",commit:"面板提交成功",done:"任务成功",failed:"任务失败",ci:"CI 转为失败"};
export type Trigger=keyof typeof triggers;
export type Rule={id:string;project:string;title:string;trigger:Trigger;minutes:number;time:string;prompt:string;enabled:boolean;next:number;last?:string;timeout:number};
export type Signal={sessionId?:string;project:string;trigger:Trigger;detail:string};
export function nextRun(rule:Rule,now:number){
  if(rule.trigger==="interval")return now+Math.max(1,rule.minutes)*60000;
  if(rule.trigger!=="daily")return 0;
  const date=new Date(now);
  const [h,m]=rule.time.split(":").map(Number);
  date.setHours(h,m,0,0);
  if(+date<=now)date.setDate(date.getDate()+1);
  return +date;
}
export function eligible(rule:Rule,signal:Signal,jobs:Job[],now:number){
  return rule.enabled && rule.project===signal.project && signal.trigger===rule.trigger &&
    (!rule.next || rule.next<=now) && !jobs.some(j=>j.context?.group===rule.id &&
      ["queued","running","retry","interrupted","budget"].includes(j.phase));
}
export function renderHook(rule:Rule,event:Signal){
  const values={project:event.project,event:triggers[event.trigger],detail:JSON.stringify(event.detail.slice(0,3000))};
  return rule.prompt.replace(/\{\{(project|event|detail)\}\}/g,(_,key:keyof typeof values)=>values[key]);
}
