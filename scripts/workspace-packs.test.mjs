import test from "node:test";
import assert from "node:assert/strict";
import {parseRules,exportRules,parseTeam,teamPackage,compareTeam,mergeTeam,teamPrompt,
  parsePlugin,checkUpdate,contributions,pluginHooks} from "../src/components/workspacePacks.ts";
const data=new Map();
globalThis.localStorage={getItem:k=>data.get(k)??null,setItem:(k,v)=>data.set(k,v)};
const rule={trigger:"daily",time:"10:30",timeout:5,minutes:20,prompt:"read",title:"make",project:"secret",id:"original",enabled:true};
test("workflow imports are inert, re-keyed and bound to destination",()=>{
  const pack=exportRules([rule]);
  assert.ok(!JSON.stringify(pack).includes("secret"));
  const [r]=parseRules(JSON.stringify(pack),"new");
  assert.equal(r.project,"new");assert.equal(r.enabled,false);assert.notEqual(r.id,rule.id);
  for(const patch of [{time:"26:00"},{trigger:"toString"},{timeout:0},{minutes:-1},{prompt:""}])
    assert.throws(()=>parseRules(JSON.stringify(exportRules([{...rule,...patch}])),"new"));
});
const base={id:"base",title:"style",kind:"rule",text:"test"};
const ours={...base,text:"our change"},theirs={...base,text:"incoming change"};
test("team conflicts require explicit choices for divergent edits and delete vs edit",()=>{
  for(const other of [[theirs],[]]){
    const changes=compareTeam([base],[ours],other);
    assert.equal(changes[0].conflict,true);assert.throws(()=>mergeTeam([ours],changes));
    changes[0].take=true;assert.deepEqual(mergeTeam([ours],changes),other);
    changes[0].take=false;assert.deepEqual(mergeTeam([ours],changes),[ours]);
  }
});
test("merge preserves independent local edits, additions and remote deletions",()=>{
  const second={...base,id:"second"},third={...base,id:"third"};
  const changes=compareTeam([base,second],[ours,second],[base,third]);
  assert.deepEqual(mergeTeam([ours,second],changes),[ours,third]);
  assert.deepEqual(compareTeam([base],[theirs],[theirs]),[]);
  assert.throws(()=>parseTeam(JSON.stringify(teamPackage([base,base]))));
  assert.throws(()=>parseTeam(JSON.stringify(teamPackage([{...base,kind:"__proto__"}]))));
});
test("context requires opt in and never includes member records",()=>{
  const team={entries:[base,{...base,id:"person",kind:"member",text:"private-member"}],active:false};
  data.set("team.v1:p",JSON.stringify(team));assert.equal(teamPrompt("p","ask"),"ask");
  data.set("team.v1:p",JSON.stringify({...team,active:true}));
  assert.match(teamPrompt("p","ask"),/style/);assert.doesNotMatch(teamPrompt("p","ask"),/private-member/);
  assert.equal(teamPrompt("other","ask"),"ask");
});
const cmd={name:"note",description:"summary",prompt:"summarize {{args}}"};
const manifest={schema:"neocoder.plugin.v1",id:"demo",name:"Sample",version:"1.0.0",commands:[cmd]};
test("unsigned plugins are inert until granted and cannot install handlers",async()=>{
  const p=await parsePlugin(JSON.stringify(manifest),"");
  const set=()=>data.set("plugins.v1:demo",JSON.stringify([p]));
  set();assert.deepEqual(contributions("demo"),[]);
  p.enabled=true;set();assert.deepEqual(contributions("demo"),[]);
  p.grants=["commands"];set();assert.equal(contributions("demo")[0].trigger,"/demo.note");
  p.enabled=false;set();assert.deepEqual(contributions("demo"),[]);
  for(const extra of [{hooks:[{title:"test",trigger:"save",prompt:"run"}]},{mcp:{command:"example",args:[]}},{skills:[cmd]},{version:"v1"}])
    await assert.rejects(parsePlugin(JSON.stringify({...manifest,...extra}),""));
  assert.throws(()=>checkUpdate(p,p));
});
test("signed payloads reject tampering, key substitution and downgrade",async()=>{
  const keys=await crypto.subtle.generateKey("Ed25519",true,["sign","verify"]);
  const signer=Buffer.from(await crypto.subtle.exportKey("raw",keys.publicKey)).toString("base64");
  const payload=JSON.stringify({...manifest,hooks:[{title:"test",trigger:"save",prompt:"run"}]});
  const signature=Buffer.from(await crypto.subtle.sign("Ed25519",keys.privateKey,new TextEncoder().encode(payload))).toString("base64");
  const pack={schema:"neocoder.signed.v1",payload,signature};
  const p=await parsePlugin(JSON.stringify(pack),signer);
  await assert.rejects(parsePlugin(JSON.stringify({...pack,payload:payload+" "}),signer));
  await assert.rejects(parsePlugin(JSON.stringify(pack),""));
  const next={...p,manifest:{...p.manifest,version:"1.1.0"}};
  checkUpdate(p,next);
  assert.throws(()=>checkUpdate(p,{...next,signer:"other"}));
  assert.throws(()=>checkUpdate(next,p));
  p.enabled=true;p.grants=["hooks"];data.set("plugins.v1:hook",JSON.stringify([p]));
  assert.equal(pluginHooks("hook")[0].trigger,"save");
  p.grants=[];data.set("plugins.v1:hook",JSON.stringify([p]));assert.deepEqual(pluginHooks("hook"),[]);
});
