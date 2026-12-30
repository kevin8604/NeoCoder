import { test } from "node:test";
import assert from "node:assert/strict";
import { createChatEvents, historyOffset, rememberSession } from "../src/components/sessionRuntime.ts";

test("concurrent mounts share the native connection and dispose only once", async () => {
  let send, starts = 0, stops = 0;
  const bus = createChatEvents(async fn => {
    starts++;
    send = fn;
    return () => stops++;
  });
  const received = [];
  const [a, b] = await Promise.all(["a", "b"].map(id => bus.subscribe(id, () => received.push(id))));
  assert.equal(starts, 1);
  send({ session_id: "a" });
  send({ Plan: { plan: { session_id: "b" } } });
  send({ Delta: { session_id: "unknown" } });
  a();
  a();
  assert.equal(stops, 0);
  send({ Delta: { session_id: "a" } });
  send({ Delta: { session_id: "b" } });
  assert.deepEqual(received, ["a", "b", "b"]);
  b();
  assert.equal(stops, 1);
  const next = await bus.subscribe("a", () => {});
  a();
  next();
  assert.equal(starts, 2);
  assert.equal(stops, 2);
});

test("history paging preserves original indexes on edit and truncation", () => {
  assert.equal(historyOffset(10000), 9920);
  assert.equal(historyOffset(10001, 9920), 9920);
  assert.equal(historyOffset(10001, 9920, 12), 12);
  assert.equal(historyOffset(3, 9920), 0);
});

test("recent session list remains bounded and distinct", () => {
  assert.deepEqual(["a","b","c","d","b"].reduce(rememberSession, []), ["b","d","c"]);
});
