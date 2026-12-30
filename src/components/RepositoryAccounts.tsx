import {invoke} from "@tauri-apps/api/core";
import {useEffect,useState} from "react";

type Account={id:string;label:string;provider:string;host:string;write:boolean;oauth:boolean};
type Vault={items:Account[];active:Record<string,string>;audit:string[]};
type Device={id:string;url:string;user:string;interval:number};
const sites={github:"github.com",gitlab:"gitlab.com",gitee:"gitee.com"};
const request=<T,>(action:object)=>invoke<T>("repository_accounts",{action});

export default function RepositoryAccounts({reload,locked}:{reload:()=>void;locked:boolean}){
  const [vault,setVault]=useState<Vault>(),[device,setDevice]=useState<Device>();
  const [label,setLabel]=useState(""),[write,setWrite]=useState(false),[oauth,setOAuth]=useState(false);
  const [provider,setProvider]=useState<keyof typeof sites>("github"),[host,setHost]=useState("github.com");
  const [busy,setBusy]=useState(false),[error,setError]=useState("");
  useEffect(()=>{request<Vault>({kind:"list"}).then(setVault).catch(e=>setError(String(e)));},[]);
  function updated(v:Vault){setVault(v);setDevice(undefined);setLabel("");setError("");reload();}
  useEffect(()=>{
    if(!device)return;
    let live=true;
    const timer=setTimeout(async()=>{
      try{
        const result=await request<Vault|{interval:number}>({kind:"poll",id:device.id});
        if(!live)return;
        if("items" in result)updated(result);
        else setDevice({...device,interval:result.interval});
      }catch(e){if(live){setDevice(undefined);setError(String(e));}}
    },device.interval*1000);
    return ()=>{live=false;clearTimeout(timer);};
  },[device]);
  async function act(action:object){
    setBusy(true);setError("");
    try{
      const result=await request<Vault|Device|null>(action);
      if(!result)setDevice(undefined);
      else if("items" in result)updated(result);
      else setDevice(result);
    }catch(e){setError(String(e));}finally{setBusy(false);}
  }
  const disabled=busy || locked || !!device;
  return <details className="ops">
    <summary>企业仓库与账号 · {vault?.items.length || 0} 个会话账号</summary>
    <p>账号按主机在所有工作区共享。令牌仅保存在本次运行的内存中，退出后清除。Git 推送与获取仍使用本机 Git 凭据。公共站点没有活动账号时沿用环境变量或 gh。</p>
    {vault?.items.map(a=><div className="audit-row" key={a.id}>
      <strong>{a.label}</strong><span>{a.host} · {a.write?"读写":"只读"} · {a.oauth?"OAuth":"令牌"}</span>
      {vault.active[a.host]===a.id?<b className="plus">使用中</b>:
        <button disabled={disabled} onClick={()=>act({kind:"select",id:a.id})}>切换</button>}
      <button disabled={disabled} onClick={()=>{if(confirm("移除本次会话中的账号 "+a.label+"？公共站点可能恢复默认凭据，平台上的授权仍需单独撤销。"))void act({kind:"forget",id:a.id});}}>移除</button>
    </div>)}
    <form className="hook-form" onSubmit={e=>{
      e.preventDefault();
      const field=e.currentTarget.elements.namedItem("secret") as HTMLInputElement;
      if(!field.value.trim() || !confirm("为 https://"+host+" 添加并立即启用"+(write?"读写":"只读")+"账号？请核对主机。切换后请重新开启相关轮询。"))return;
      void act({kind:"add",host,label:label.trim(),provider,write,[oauth?"client":"token"]:field.value.trim()});
      field.value="";
    }}>
      <div className="audit-row">
        <select aria-label="托管平台" disabled={disabled} value={provider} onChange={e=>{
          const key=e.target.value as keyof typeof sites;setProvider(key);setHost(sites[key]);setOAuth(false);
        }}>{Object.keys(sites).map(k=><option key={k}>{k}</option>)}</select>
        <input required disabled={disabled || provider==="gitee"} aria-label="仓库主机" value={host} onChange={e=>setHost(e.target.value.trim().toLowerCase())}/>
        <input required disabled={disabled} aria-label="账号备注" placeholder="账号备注" value={label} onChange={e=>setLabel(e.target.value)}/>
        <label><input disabled={disabled} type="checkbox" checked={write} onChange={e=>setWrite(e.target.checked)}/>允许远端写入</label>
      </div>
      <div className="audit-row">
        <select disabled={disabled || provider==="gitee"} aria-label="认证方式" value={oauth?"oauth":"token"} onChange={e=>setOAuth(e.target.value==="oauth")}>
          <option value="token">访问令牌</option><option value="oauth">OAuth 设备授权</option>
        </select>
        <input key={host+oauth} name="secret" required disabled={disabled} type={oauth?"text":"password"} autoComplete="off" placeholder={oauth?"Client ID":"访问令牌"} aria-label={oauth?"Client ID":"访问令牌"}/>
        <button disabled={disabled}>{oauth?"获取设备码":"添加会话账号"}</button>
      </div>
    </form>
    <small>私有 GitHub Enterprise 或 GitLab 请填写可信 HTTPS 主机名。令牌在首次访问 API 时验证。只读限制由客户端执行，请同时配置最小授权。</small>
    {oauth && <p>需要已启用设备授权的 OAuth 应用。{provider==="github"?"GitHub 将请求 repo 范围。":"GitLab 将按读写配置请求 read_api 或 api。"}</p>}
    {device && <div role="status"><p>在浏览器访问 <code>{device.url}</code>，输入 <b>{device.user}</b>，等待授权完成。</p>
      <button onClick={()=>navigator.clipboard.writeText(device.url)}>复制授权地址</button>
      <button disabled={busy} onClick={()=>act({kind:"cancel",id:device.id})}>取消授权</button></div>}
    {error && <p role="alert" className="minus">{error}</p>}
    <details onToggle={e=>{if(e.currentTarget.open)request<Vault>({kind:"list"}).then(setVault).catch(e=>setError(String(e)));}}>
      <summary>本次会话的账号操作记录</summary><pre>{vault?.audit.join("\n") || "暂无记录"}</pre>
    </details>
  </details>;
}
