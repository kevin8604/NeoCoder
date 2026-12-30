import {test} from "node:test";
import assert from "node:assert/strict";
import {cleanLog,eligible,nextRun,parsePlan,renderHook} from "../src/components/operations.ts";
import {TaskQueue,defaults} from "../src/components/taskQueue.ts";
const rule={id:"hook",title:"check",project:"demo",trigger:"save",minutes:5,time:"09:00",timeout:10,
  enabled:true,next:0,prompt:"{{project}} / {{event}} / {{detail}}"};
const event={project:"demo",trigger:"save",detail:"src/file.ts"};
test("strip ANSI and redact common secrets before CI analysis",()=>{
  assert.equal(cleanLog("\x1b[31mFAIL\x1b[0m\nAPI_KEY=super-secret\nAuthorization: Bearer abc"),"FAIL\nAPI_KEY=***\nAuthorization: ***");
});
test("AI cannot choose arbitrary agent ids or trigger a malformed plan",()=>{
  const roles=[{role:"dev",task:"code"},{role:"qa",task:"tests"}];
  assert.deepEqual(parsePlan(JSON.stringify(roles.map(a=>({...a,agent:"some-id"})))),roles);
  assert.throws(()=>parsePlan('[{"role":"dev"}]'));
  assert.throws(()=>parsePlan(JSON.stringify([...roles,...roles,...roles,...roles])));
});
test("interval and local daily deadlines never replay old slots",()=>{
  const now=+new Date(2026,2,15,9,5);
  assert.equal(nextRun({...rule,trigger:"interval"},now),now+300000);
  assert.equal(nextRun({...rule,trigger:"daily"},now),+new Date(2026,2,16,9,0));
  assert.equal(nextRun(rule,now),0);
});
test("hooks are project scoped, inactive or overlapping triggers do not run",()=>{
  assert.equal(renderHook(rule,event),'demo / 编辑器保存 / "src/file.ts"');
  assert.ok(eligible(rule,event,[],1));
  for(const r of [{enabled:false},{project:"different"},{trigger:"failed"},{next:2}])
    assert.ok(!eligible({...rule,...r},event,[],1));
  for(const phase of ["queued","running","retry","interrupted","budget"])
    assert.ok(!eligible(rule,event,[{context:{group:"hook"},phase}],1));
});
test("single dispatch while snapshot pending and trigger uses validated checkout",async()=>{
  globalThis.localStorage={getItem:()=>null,setItem:()=>{}};
  globalThis.window={__TAURI_INTERNALS__:{invoke:async()=>({head:"head",version:"work"})}};
  const {fire,startWorkflows,changeRule,getRules}=await import("../src/components/workflowStore.ts");
  const calls=[];
  const stop=startWorkflows(async spec=>{calls.push(spec);return "job";},"demo");
  try{
    changeRule(rule.id,rule);
    const signal={...event,sessionId:"a"};
    await Promise.all([fire(rule,signal),fire(rule,signal)]);
    assert.equal(calls.length,1);
    assert.deepEqual(calls[0].baseline,{sessionId:"a",head:"head",version:"work",source:{kind:"work"}});
    assert.match(getRules()[0].last,/已入队/);
  }finally{stop();}
});
test("team members use isolated runners and keep bounded reports after completion",async()=>{
  const q=new TaskQueue({read:async()=>undefined,write:async()=>{}});
  const runs=[];
  for(const role of ["qa","dev"]){
    q.bind(role,{root:role,run:async j=>runs.push(j.root)});
    q.enqueue([role,"task","agent",role,undefined,false,undefined,undefined,role],"demo","","",defaults,false,undefined,
      {kind:"team",role,group:"team",label:"goal"});
  }
  await new Promise(resolve=>setImmediate(resolve));
  assert.deepEqual(runs.sort(),["dev","qa"]);
  q.finish("qa","done","","x".repeat(7000));
  const job=q.snapshot().jobs.find(j=>j.session==="qa");
  assert.equal(job.output.length,6000);
  assert.equal(job.context.group,"team");
  assert.equal(job.args,undefined);
});
