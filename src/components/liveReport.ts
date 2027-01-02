export type Result = {
  id:string, model:string, passed:boolean, failures?:string[], error?:string,
  answer?:{text:string, elapsed_ms:number, first_token_ms:number, output_tokens?:number|null}
};

export function summarize(rows:Result[], models:string[], count:number) {
  const summaries=models.map(model=>{
    const responses=rows.filter(r=>r.model===model);
    const completed=responses.filter(r=>r.answer);
    return {
      model, passed:completed.filter(r=>r.passed).length, completed:completed.length,
      interrupted:responses.length-completed.length, skipped:count-responses.length,
      averageMs:completed.length?Math.round(completed.reduce((n,r)=>n+r.answer!.elapsed_ms,0)/completed.length):null,
      tokens:completed.length && completed.every(r=>r.answer!.output_tokens!=null)
        ?completed.reduce((n,r)=>n+r.answer!.output_tokens!,0):null
    };
  });
  const improved:string[]=[], regressed:string[]=[];
  let paired=0;
  for(const base of rows.filter(r=>r.model===models[0] && r.answer)){
    const other=rows.find(r=>r.model===models[1] && r.id===base.id && r.answer);
    if(!other)continue;
    paired++;
    if(base.passed!==other.passed)(other.passed?improved:regressed).push(base.id);
  }
  return {summaries,paired,improved,regressed};
}
