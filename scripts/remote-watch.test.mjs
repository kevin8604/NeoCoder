// node --test scripts/remote-watch.test.mjs (Node 22.18+)
import test, {afterEach} from "node:test";
import assert from "node:assert/strict";
import {startWatch,stopWatch,currentWatch,poll,markRead,updateWatch,stopSession} from "../src/components/remoteWatch.ts";

const base = {pr:{head:{sha:"123"},state:"open"},warnings:[],comments:[],reviews:[],
  checks:{check_runs:[{status:"running"}]}};
const approved = {...base,reviews:[{id:"amy",user:{login:"amy"},state:"APPROVED"}]};
function start(read, interval=60000) {
  startWatch({id:"test",session:"session",title:"Test PR",latest:base,interval,read});
}
afterEach(()=>{stopSession("session");markRead(true);});

test("polls automatically and groups changes without repeating them",async()=>{
  const result = {...approved,checks:{check_runs:[{status:"success"}]}};
  const changed = new Promise(resolve=>start(async()=>{resolve();return result;},10));
  await changed;
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(currentWatch().unread,1);
  assert.match(currentWatch().alerts[0].text,/amy · 已批准，CI 通过/);
  await poll("test");
  assert.equal(currentWatch().unread,1);
  markRead();
  updateWatch("test",{...result,pr:{...base.pr,state:"closed",merged:true}});
  assert.equal(currentWatch().jobs.length,0);
  assert.equal(currentWatch().alerts[0].text,"已合并");
});

test("one request at a time and no updates after unsubscribe",async()=>{
  let finish,calls=0;
  start(()=>new Promise(resolve=>{calls++;finish=resolve;}));
  const active=poll("test");
  await poll("test");
  assert.equal(calls,1);
  stopWatch("test");
  finish(approved);
  await active;
  assert.equal(currentWatch().unread,0);
  assert.equal(currentWatch().jobs.length,0);
});

test("errors back off, partial snapshots cannot repeat approvals",async()=>{
  start(async()=>{throw Error("offline");});
  await poll("test"); await poll("test");
  assert.equal(currentWatch().jobs[0].failures,2);
  assert.equal(currentWatch().unread,1);
  updateWatch("test",approved);
  updateWatch("test",{...base,warnings:["批准状态 · 403"]});
  updateWatch("test",approved);
  assert.equal(currentWatch().unread,2);
  assert.equal(currentWatch().jobs[0].failures,0);
  updateWatch("test",base);
  assert.match(currentWatch().alerts[0].text,/批准已失效/);
});

test("manual refresh supersedes a stale in-flight poll",async()=>{
  let finish;
  start(()=>new Promise(resolve=>{finish=resolve;}));
  const active=poll("test");
  updateWatch("test",approved);
  finish(base);
  await active;
  assert.equal(currentWatch().jobs[0].latest,approved);
  assert.equal(currentWatch().unread,1);
});

test("review comments, changes requested and CI failures are isolated by session",()=>{
  start(async()=>base);
  startWatch({id:"second",session:"other",title:"Other",latest:base,interval:60000,read:async()=>base});
  try {
    updateWatch("second",{...base,reviews:[{id:7,user:{login:"Lee"},state:"CHANGES_REQUESTED"}],
      comments:[{id:11,user:{login:"Alex"},body:"comment"}],checks:{check_runs:[{status:"failed"}]}});
    const [alert]=currentWatch().alerts;
    assert.equal(alert.title,"Other");
    assert.match(alert.text,/Lee · 要求修改，Alex · 新增评论，CI 未通过/);
    stopSession("other");
    assert.equal(currentWatch().jobs[0].id,"test");
  } finally {stopSession("other");}
});

test("only a new CI failure or a new failing SHA fires a workflow",()=>{
  const signals=[];
  startWatch({id:"test",session:"session",title:"PR",latest:base,interval:60000,read:async()=>base,onFailure:s=>signals.push(s)});
  const failure={...base,checks:{check_runs:[{status:"completed",conclusion:"failure"}]}};
  updateWatch("test",failure);
  updateWatch("test",{...base,warnings:["CI 缺失"]});
  updateWatch("test",failure);
  updateWatch("test",{...failure,pr:{...base.pr,head:{sha:"456"}}});
  assert.equal(signals.length,2);
  assert.match(signals[1],/456/);
});
