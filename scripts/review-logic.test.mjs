import test from "node:test";
import assert from "node:assert/strict";
import { prepare, parseReview } from "../src/components/reviewLogic.ts";
import { audits, auditPR, clearAudits, localAudit, recheck, remoteKey, subscribePR } from "../src/components/auditStore.ts";

const file={filename:"src/中文.ts",patch:"@@ -7,2 +8,2 @@\n ctx\n-old\n+new\n@@ -22 +41 @@ fn\n-old\n+next"};
const issue={path:file.filename,line:9,severity:"high",title:"bug",detail:"cause",suggestion:"fix"};
const {excerpts}=prepare([file]);
test("validate new line positions in separate hunks and sort unique findings",()=>{
  assert.deepEqual(excerpts[0].added,[9,41]);
  const issues=[{...issue,line:41,severity:"low"},issue,issue,{...issue,line:8},{...issue,path:"fake"}];
  const result=parseReview("~~~json\n".replace("~~~","\x60\x60\x60")+JSON.stringify({issues,summary:"ok",resolution:"fixed"})+"\n\x60\x60\x60",excerpts);
  assert.deepEqual(result.issues.map(i=>i.line),[9,41]);
  assert.equal(result.rejected,2);
  assert.equal(result.resolution,"uncertain");
  assert.throws(()=>parseReview("{}",excerpts));
  assert.throws(()=>parseReview("bad",excerpts));
});
test("exclude unsafe paths, common secrets, missing patches and count truncation",()=>{
  const files=["../bad","C:/private","/x","a/.git/index","a/.env.local","id_rsa","key.pem"].map(filename=>({...file,filename}));
  assert.equal(prepare([...files,{filename:"image"}]).omitted,8);
  assert.equal(prepare([file],22).omitted,1);
});
const target={sessionId:"session",project:"root"};
const remote={provider:"github",destination:"demo",name:"origin"};
test("review only latest queued version, subscription isolates PR and deduplicates polling",async()=>{
  let calls=0;
  globalThis.window={__TAURI_INTERNALS__:{invoke:async(cmd,args)=>{
    if(cmd==="task_remote_action")return [file];
    if(cmd==="review_snapshot")return {files:[file],omitted:0};
    assert.equal(cmd,"analyze_changes");calls++;
    return JSON.stringify({summary:"ok",issues:[issue]});
  }}};
  const key=remoteKey(target.sessionId,remote,5);
  await auditPR(target,remote,5,"v1",1,true);
  assert.equal(calls,0);
  subscribePR(key,true);
  await Promise.all(["v1","v2","v2"].map(sha=>auditPR(target,remote,5,sha,1,true)));
  assert.equal(calls,1);
  assert.equal(audits()[key].head,"v2");
  await localAudit(target,{kind:"work"});
  assert.equal(audits()[target.sessionId].result.issues.length,1);
  clearAudits(target.sessionId);
  assert.equal(subscribePR(key),false);
  assert.equal(audits()[key],undefined);
});
test("deletion-only recheck includes original finding, no pass for unrelated or incomplete patches",async()=>{
  let omitted=0;
  const deletion={filename:file.filename,patch:"@@ -1 +0,0 @@\n-old"};
  globalThis.window={__TAURI_INTERNALS__:{invoke:async(cmd,args)=>{
    if(cmd==="review_snapshot")return {files:[deletion],omitted};
    const input=JSON.parse(args.input);
    assert.deepEqual(input.previous,issue);
    assert.deepEqual(input.files[0].lines,["-: old"]);
    return JSON.stringify({summary:"ok",issues:[],resolution:"fixed"});
  }}};
  async function verify(expected) {
    await recheck(target,{base:"abc",issue,origin:"source"});
    assert.equal(audits()[target.sessionId].result.resolution,expected);
  }
  await verify("fixed");
  omitted=1;
  await verify("uncertain");
  omitted=0;deletion.filename="other.ts";
  await verify("uncertain");
  clearAudits(target.sessionId);
});
