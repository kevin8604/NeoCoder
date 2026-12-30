import {useState} from "react";
export function download(name:string,data:object){
  const url=URL.createObjectURL(new Blob([JSON.stringify(data,null,2)],{type:"application/json"}));
  const link=document.createElement("a");link.href=url;link.download=name;link.click();
  setTimeout(()=>URL.revokeObjectURL(url),2000);
}
export function ImportPack({label,apply}:{label:string;apply:(s:string)=>void|Promise<void>}){
  const [error,set]=useState("");
  return <label className="pack-file">{label}
    <input type="file" accept=".json,application/json" aria-label={label} onChange={async e=>{
      const f=e.currentTarget.files?.[0];e.currentTarget.value="";
      if(!f)return;
      try{set("");if(f.size>524288)throw Error("包不能超过 512 KB");await apply(await f.text());}
      catch(e){set(String(e));}
    }}/>
    {error && <span className="minus" role="alert">{error}</span>}
  </label>;
}
