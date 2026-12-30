import {test} from "node:test";
import assert from "node:assert/strict";
import {framePoint,localAddress,mergeEvents,redact,diagnose} from "../src/components/previewLogic.ts";

test("map scaled clicks to bounded viewport coordinates",()=>{
  assert.deepEqual(framePoint(150,100,300,200,1200,800),{x:600,y:400});
  assert.deepEqual(framePoint(-1,500,300,200,1200,800),{x:0,y:799});
});
test("detect ANSI-colored local server output without accepting LAN or app port",()=>{
  assert.equal(localAddress("LAN: http://10.0.0.2:8000/"),"");
  assert.equal(localAddress("http://localhost:1420/"),"");
  assert.equal(localAddress("http://localhost:5000@foreign/"),"");
  assert.equal(localAddress("Local: http://localhost:\x1b[1m5173\x1b[0m/"),"http://localhost:5173");
});
test("deduplicate, classify and bound diagnostics",()=>{
  const e={kind:"网络",text:"HTTP 404",url:"/missing"};
  const data=mergeEvents([],[e,e]);
  assert.equal(data[0].count,2);
  assert.match(diagnose(data[0]),/路径/);
  assert.equal(mergeEvents(data,Array.from({length:102},(_,i)=>({...e,text:String(i)}))).length,100);
});
test("strip query and common credentials before making a draft",()=>{
  const text=redact("http://localhost:3000/foo?token=example Authorization: Bearer example password=example");
  assert.ok(!text.includes("example"), text);
});

import {compareIssues} from "../src/components/previewLogic.ts";
test("rechecks distinguish recurring, newly seen and unobserved errors",()=>{
  const err=text=>({kind:"异常",url:"/page",text,count:1});
  assert.deepEqual(compareIssues([err("a"),err("b")],[err("b"),err("c"),err("c")]),{retained:1,added:1,absent:1});
});
