import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Bell, RefreshCw, X } from "lucide-react";
import { ciState, currentWatch, markRead, poll, stopWatch, subscribe } from "./remoteWatch";

export default function WatchCenter() {
  const {alerts,unread,jobs}=useSyncExternalStore(subscribe,currentWatch);
  const dialog=useRef<HTMLDialogElement>(null);
  const [toast,setToast]=useState(false);
  const newest=alerts[0];
  useEffect(()=>{
    if (!unread || !newest) { setToast(false); return; }
    if (dialog.current?.open) { markRead(); return; }
    setToast(true);
    const timer=setTimeout(()=>setToast(false),6500);
    return ()=>clearTimeout(timer);
  },[newest,unread]);
  const open=()=>{markRead();dialog.current?.showModal();};
  return <>
    <button title="审查通知与自动刷新" aria-label="审查通知与自动刷新" onClick={open}>
      <Bell size={16}/>{unread ? <b className="watch-count">{unread}</b> : jobs.length>0 && <i className="watch-dot"/>}
    </button>
    {toast && newest && <button className="watch-toast" role="status" onClick={open}>
      <strong>{newest.title}</strong>{newest.text}
    </button>}
    <dialog className="delivery watch-center" ref={dialog} aria-label="审查通知">
      <header><Bell size={16}/><strong>审查通知</strong><span>本次运行</span>
        <button title="关闭通知" onClick={()=>dialog.current?.close()}><X size={16}/></button>
      </header>
      <section>
        <strong>自动刷新 · {jobs.length}</strong>
        {!jobs.length && <p>在「变更 → 远端与 PR」查询提交或审查后，开启自动刷新。关闭面板后仍可接收通知。</p>}
        {jobs.map(j=><div key={j.id} className="watch-entry">
          <div><strong>{j.title}</strong>
            <p>{ciState(j.latest) || "暂无 CI 结果"} · {j.running ? "正在刷新…" : "上次更新 " + new Date(j.at).toLocaleTimeString() + " · 每 " + j.interval/1000 + " 秒"}</p>
            {j.error && <p className="warn">{j.error} · 将延迟重试</p>}
          </div>
          <button disabled={j.running} title="立即刷新" onClick={()=>void poll(j.id)}><RefreshCw size={14}/></button>
          <button onClick={()=>stopWatch(j.id)}>停止</button>
        </div>)}
        <div className="remote-line"><strong>最近通知</strong>
          <button disabled={!alerts.length} onClick={()=>markRead(true)}>清空</button>
        </div>
        {!alerts.length && <p>暂无新通知</p>}
        {alerts.map(a=><div key={a.id} className="watch-entry">
          <div><strong>{a.title}</strong><p>{a.text}</p></div>
          <small>{new Date(a.time).toLocaleTimeString()}</small>
        </div>)}
      </section>
    </dialog>
  </>;
}
