// node --test scripts/task-queue.test.mjs (Node 22.18+)
import test from "node:test";
import assert from "node:assert/strict";
import { TaskQueue, defaults, latestJob } from "../src/components/taskQueue.ts";

const flush=()=>new Promise(resolve=>setImmediate(resolve));
function fixture(saved) {
  let snapshot=saved;
  const calls=[];
  const queue=new TaskQueue({read:async()=>snapshot,write:async state=>{snapshot=structuredClone(state);}});
  const bind=(id,root=id,run=async j=>calls.push(j.session))=>queue.bind(id,{root,run});
  const add=(id,opts={},root=id,mode="agent")=>{
    bind(id,root);
    return queue.enqueue([id,"Task "+id,mode,"dev",["ctx"],true,["data:image/mock"],[],root],root,"model","high",{...defaults,...opts});
  };
  const job=id=>latestJob(queue.snapshot().jobs,id);
  return {queue,calls,bind,add,job,saved:()=>snapshot};
}

test("pause, priority, FIFO ties and concurrency slots stay occupied until a terminal event",async()=>{
  const {queue:q,calls,add}=fixture();
  q.settings(2,true);add("a");add("b",{priority:2});add("c",{priority:2});add("d");
  await flush();assert.deepEqual(calls,[]);
  q.settings(2,false);await flush();assert.deepEqual(calls,["b","c"]);
  q.settings(1,false);q.finish("b","done");await flush();assert.equal(calls.length,2);
  q.finish("c","done");await flush();assert.deepEqual(calls,["b","c","a"]);
  q.finish("a","cancelled");await flush();assert.equal(calls.at(-1),"d");
});

test("dependency priority inheritance, cycle rejection, failures block downstream until retry succeeds",async()=>{
  const {queue:q,calls,add,job}=fixture();
  q.settings(1,true);
  add("unrelated");const a=add("a",{priority:0});
  const b=add("b",{priority:2,deps:[a]});
  assert.throws(()=>q.configure(a,{...defaults,deps:[b]}),/依赖/);
  q.settings(1,false);await flush();assert.deepEqual(calls,["a"]);
  q.finish("a","failed","forbidden");await flush();assert.equal(job("b").phase,"queued");
  q.retry(a);q.finish("unrelated","done");await flush();assert.equal(job("a").attempts,2);
  q.finish("a","done");await flush();assert.equal(calls.at(-1),"b");
});

test("same directory and subdirectories serialize writers but allow Ask and separate Worktrees",async()=>{
  const {queue:q,calls,add}=fixture();
  q.settings(5,false);add("x",{},"D:\\Repo");add("y",{},"d:/repo/sub","edit");
  add("z",{},"d:/repo","ask");add("w",{},"d:/repo-other");
  await flush();assert.deepEqual(calls,["x","z","w"]);
  q.finish("x","done");await flush();assert.equal(calls.at(-1),"y");
});

test("retry only transient errors, respect retry limit and allow cancellation during backoff",async t=>{
  t.mock.timers.enable({apis:["Date","setTimeout"],now:10000});
  const {queue:q,calls,add,job}=fixture();
  add("a",{retries:1});await flush();
  q.finish("a","failed","HTTP 503");await flush();assert.equal(job("a").phase,"retry");
  t.mock.timers.tick(4999);await flush();assert.equal(calls.length,1);
  t.mock.timers.tick(1);await flush();assert.equal(calls.length,2);
  q.finish("a","failed","HTTP 503");await flush();assert.equal(job("a").phase,"failed");
  const b=add("b",{retries:2});await flush();q.finish("b","failed","timeout");q.cancel(b);
  add("c",{retries:3});await flush();q.finish("c","failed","permission denied");
  t.mock.timers.tick(50000);await flush();
  assert.equal(job("b").phase,"cancelled");assert.equal(job("c").phase,"failed");
  assert.equal(calls.length,4);
});

test("reload holds queued work and never duplicates live sessions; manual recovery keeps payload",async()=>{
  const first=fixture();first.queue.settings(2,false);
  first.add("live");const id=first.add("interrupted");first.add("waiting",{deps:[id]});await flush();
  const {queue:q,calls,bind,job}=fixture(first.saved());
  await q.initialize(["live"]);
  for(const id of ["live","interrupted","waiting"])bind(id);
  await flush();assert.deepEqual(calls,[]);assert.equal(q.snapshot().paused,true);
  assert.equal(job("interrupted").phase,"interrupted");
  q.retry(id);q.settings(2,false);await flush();
  assert.deepEqual(calls,["interrupted"]);assert.equal(job("interrupted").args[6][0],"data:image/mock");
  q.finish("interrupted","done");await flush();assert.equal(job("interrupted").args,undefined);
  assert.equal(calls.at(-1),"waiting");
});

test("restored task cannot silently run against a different root",async()=>{
  const f=fixture();f.queue.settings(1,true);f.add("t");await flush();
  const restored=fixture(f.saved());await restored.queue.initialize();
  restored.bind("t","other");restored.queue.settings(1,false);await flush();
  assert.deepEqual(restored.calls,[]);assert.equal(restored.job("t").phase,"interrupted");
});

test("queued settings are editable, cancel and missing dependencies never silently release blocked tasks",async()=>{
  const {queue:q,calls,add,job}=fixture();
  q.settings(1,true);const a=add("a");const b=add("b",{deps:[a]});
  q.cancel(a);q.settings(1,false);await flush();
  assert.equal(job("b").phase,"queued");assert.deepEqual(calls,[]);
  q.configure(b,defaults);await flush();assert.deepEqual(calls,["b"]);
  assert.throws(()=>add("b"),/待处理/);
});

test("an old dispatch failure cannot mark a newer request failed",async()=>{
  const {queue:q,bind,job}=fixture();
  let reject;
  bind("s","",()=>new Promise((_,fail)=>{reject=fail;}));
  q.enqueue(["s","first","ask"],"","","");await flush();
  q.finish("s","done");
  bind("s","",async()=>{});
  q.enqueue(["s","next","ask"],"","","");await flush();
  reject(Error("old IPC failure"));await flush();
  assert.equal(job("s").phase,"running");
});

test("budget continuation keeps its dependency identity and holds downstream tasks",async()=>{
  const {queue:q,add,job}=fixture();
  const first=add("a");add("b",{deps:[first]});await flush();
  q.finish("a","budget");await flush();assert.equal(job("b").phase,"queued");
  const next=q.enqueue(["a","Continue","agent","dev",[],false,[],[],"a"],"a","","",defaults,true);
  assert.equal(next,first);await flush();
  assert.equal(job("b").phase,"queued");
  q.finish("a","done");await flush();assert.equal(job("b").phase,"running");
});

test("durable running record is written before the worker starts",async()=>{
  const {queue:q,saved,bind}=fixture();
  let persisted;
  bind("s","",async()=>{persisted=saved().jobs[0].phase;});
  q.enqueue(["s","payload","ask"],"","","");await flush();
  assert.equal(persisted,"running");
});

test("only successful repair triggers one recheck across retries and reload",async()=>{
  const f=fixture();
  f.bind("fix","tree");
  const repair={base:"abc",origin:"parent",issue:{title:"guard"}};
  const id=f.queue.enqueue(["fix","fix","agent","orchestrator",undefined,false,undefined,undefined,"tree"],"root","","",defaults,false,repair);
  await flush();
  f.queue.finish("fix","failed");
  assert.equal(f.queue.claimRecheck(id),false);
  f.queue.retry(id);
  await flush();
  f.queue.finish("fix","done");
  assert.equal(f.queue.claimRecheck(id),true);
  assert.equal(f.queue.claimRecheck(id),false);
  await flush();
  const restored=fixture(f.saved());
  await restored.queue.initialize();
  assert.equal(restored.job("fix").repair.base,"abc");
  assert.equal(restored.queue.claimRecheck(id),false);
});

test("autonomous settings survive budget continuation and cannot cross projects",async()=>{
  const {queue:q,bind,job}=fixture();
  bind("a");
  const settings={teamwork:true,check:"npm",repairs:2,memory:"项目约定"};
  const args=["a","task","agent","dev",[],false,[],[],"a"];
  q.enqueue([...args,settings],"a","m","",defaults);
  await flush();
  q.finish("a","budget");
  assert.throws(()=>q.enqueue([...args.slice(0,8),"b"],"b","m","",defaults,true),/工作区/);
  assert.throws(()=>q.enqueue(["a","again","ask",...args.slice(3)],"a","m","",defaults,true),/Agent/);
  q.enqueue([...args],"a","m","",defaults,true);
  await flush();
  assert.deepEqual(job("a").args[9],settings);
  q.finish("a","done");
  assert.equal(job("a").args,undefined);
});

test("verification failure with network output never retries the entire task",async()=>{
  const {queue:q,add,job}=fixture();
  add("a",{retries:3});
  await flush();
  q.finish("a","failed","[VERIFY] test timed out 500");
  assert.equal(job("a").phase,"failed");
  assert.equal(job("a").automatic,0);
});
