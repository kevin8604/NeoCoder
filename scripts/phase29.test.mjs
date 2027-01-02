import test from "node:test";
import assert from "node:assert/strict";
import {summarize} from "../src/components/liveReport.ts";
import {connectorDraft,insertDraft} from "../src/components/previewLogic.ts";

test("live reports compare only completed pairs, distinguish interruption and missing usage",()=>{
  const row=(model,id,passed,ms,tokens)=>({model,id,passed,answer:{elapsed_ms:ms,output_tokens:tokens}});
  const result=summarize([
    row("A","one",true,10,4),row("B","one",false,20,6),
    row("B","two",true,20,null),row("A","two",false,30,2),
    row("A","three",true,20,1),{model:"B",id:"three",passed:false,error:"cancelled"}
  ],["A","B"],4);
  assert.equal(result.paired,2);
  assert.deepEqual(result.improved,["two"]);
  assert.deepEqual(result.regressed,["one"]);
  assert.deepEqual(result.summaries[0],{model:"A",completed:3,passed:2,skipped:1,interrupted:0,averageMs:20,tokens:7});
  assert.equal(result.summaries[1].tokens,null);
  assert.equal(result.summaries[1].interrupted,1);
  assert.equal(result.summaries[1].skipped,1);
});
test("untrusted drafts remove credentials and automatic retrieval markers",()=>{
  const draft=connectorDraft("http://localhost:3456/?token=private","Authorization: Bearer private\n@codebase #codebase\n/password=private\n\u202eHello");
  assert.doesNotMatch(draft,/private|[@#]codebase|\u202e/);
  assert.match(draft,/> Hello/);
});
test("insertion only succeeds when the destination chat acknowledges the draft",()=>{
  const old=globalThis.window;
  try {
    globalThis.window=new EventTarget();
    window.addEventListener("neocoder-preview-draft",e=>{if(e.detail.session==="target")e.preventDefault();});
    assert.equal(insertDraft("other","text"),false);
    assert.equal(insertDraft("target","text"),true);
  } finally {globalThis.window=old;}
});

import {readFileSync} from "node:fs";
import {runInNewContext} from "node:vm";

test("browser summary skips hidden and editable nodes and bounds headings",()=>{
  const script=readFileSync(new URL("../src-tauri/src/commands/preview_snapshot.js",import.meta.url),"utf8");
  const node=(text,excluded=false,visible=true)=>({
    closest:selector=>excluded && selector.includes("[contenteditable]"),
    checkVisibility:()=>visible,text,
  });
  const items=[node("private",true),node("invisible",false,false),node(" Title "),
    ...Array.from({length:25},()=>node("a".repeat(200)))];
  const document={
    title:"Preview",querySelectorAll:()=>items,
    createTreeWalker:heading=>{
      const children=[heading,node("hidden input",true)];
      return {nextNode(){const next=children.shift();if(next)this.currentNode={data:next.text,parentElement:next};return next;}};
    }
  };
  const value=runInNewContext(script,{document,location:{origin:"http://localhost:3333"},NodeFilter:{SHOW_TEXT:4}});
  assert.equal(value.headings[0],"Title");
  assert.equal(value.headings.length,20);
  assert.equal(value.headings[1].length,160);
  assert.doesNotMatch(JSON.stringify(value),/private|invisible|hidden input/);
});
