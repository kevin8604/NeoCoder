import { TaskQueue, type QueueState } from "./taskQueue.ts";

// Keep the message and any attachments together in one transactional record.
// Completed/cancelled tasks retain their summary only.
let database:Promise<IDBDatabase> | undefined;
function open() {
  return database ??= new Promise<IDBDatabase>((resolve,reject)=>{
    const request=indexedDB.open("neocoder-local-queue",1);
    request.onupgradeneeded=()=>request.result.createObjectStore("queue");
    request.onerror=()=>reject(request.error);
    request.onsuccess=()=>resolve(request.result);
    request.onblocked=()=>reject(new Error("queue database busy"));
  });
}
export const queue = new TaskQueue({
  async read() {
    const db=await open();
    return new Promise<QueueState | undefined>((resolve,reject)=>{
      const request=db.transaction("queue").objectStore("queue").get("state");
      request.onsuccess=()=>resolve(request.result);
      request.onerror=()=>reject(request.error);
    });
  },
  async write(state) {
    const db=await open();
    return new Promise<void>((resolve,reject)=>{
      const tx=db.transaction("queue","readwrite");
      tx.oncomplete=()=>resolve();
      tx.onabort=()=>reject(tx.error);
      tx.objectStore("queue").put(state,"state");
    });
  }
});
