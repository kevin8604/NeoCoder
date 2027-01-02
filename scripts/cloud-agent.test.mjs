import test from "node:test";
import assert from "node:assert/strict";
import {startCloudAgent, listCloudTasks, getCloudTask, cancelCloudTask, resumeCloudTask} from "../src/hooks/useTauri.ts";

const calls = [];
const failed = {id: "bad", status: {failed: "missing tree"}, worktree: {path: "repo-task"}};
globalThis.window = {__TAURI_INTERNALS__: {
  async invoke(command, args) {
    calls.push([command, args]);
    if (args.taskId === "missing") throw Error("not found");
    if (command === "start_cloud_agent") return "task-1";
    if (command === "get_cloud_task") return failed;
    if (command === "list_cloud_tasks") return [failed, {id:"ok",status:"running"}];
    return null; // Rust Result<(), String> on success
  }
}};

test("cloud submission carries the selected project inside params", async () => {
  assert.equal(await startCloudAgent("test","session-1","reviewer","selected"),"task-1");
  assert.deepEqual(calls.at(-1),["start_cloud_agent",{params:{
    message:"test", session_id:"session-1", agent_id:"reviewer", project_path:"selected", pr_config:null
  }}]);
});

test("failed task variants show their reason, preserve worktree and stay retryable",async()=>{
  const [bad,ok]=await listCloudTasks();
  assert.deepEqual(bad,await getCloudTask("bad"));
  assert.equal(bad.status,"failed");
  assert.equal(bad.error,"missing tree");
  assert.equal(bad.worktree.path,"repo-task");
  assert.equal(ok.status,"running");
});

test("cancel and resume distinguish a successful void response from a rejected command",async()=>{
  assert.equal(await cancelCloudTask("ok"),true);
  assert.equal(await resumeCloudTask("old","chosen"),true);
  assert.deepEqual(calls.at(-1),["resume_cloud_task",{taskId:"old",legacyProject:"chosen"}]);
  assert.equal(await cancelCloudTask("missing"),false);
  assert.equal(await resumeCloudTask("missing"),false);
});
