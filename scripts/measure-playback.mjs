import {execFile} from "node:child_process";
import {promisify} from "node:util";
import {setTimeout as delay} from "node:timers/promises";
import assert from "node:assert/strict";
const run=promisify(execFile);

async function sample(pid) {
  // Only process identifiers and resource counters, never command lines.
  assert.ok(Number.isInteger(pid) && pid>0);
  if(process.platform==="linux") {
    const {linuxSample}=await import("./linux-resources.mjs");
    return linuxSample(pid);
  }
  const script=`
    $tree=@(${pid})
    $processes=Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId
    for($i=0;$i -lt $tree.Count;$i++){
      $parent=$tree[$i]
      $tree+=@($processes | Where-Object ParentProcessId -eq $parent | Select-Object -ExpandProperty ProcessId)
    }
    $rows=Get-Process -Id $tree -ErrorAction SilentlyContinue
    [PSCustomObject]@{count=$rows.Count; cpu=($rows.CPU | Measure-Object -Sum).Sum;
      mib=[math]::Round(($rows.PrivateMemorySize64 | Measure-Object -Sum).Sum / 1MB,1);
      handles=($rows.HandleCount | Measure-Object -Sum).Sum; cores=[Environment]::ProcessorCount} | ConvertTo-Json -Compress`;
  const {stdout}=await run("pwsh",["-NoProfile","-NonInteractive","-Command",script],{windowsHide:true});
  return {...JSON.parse(stdout),at:performance.now()};
}
function report(label,a,b) {
  const cpu=b.total ? 100*(b.cpu-a.cpu)/(b.total-a.total) : 100000*(b.cpu-a.cpu)/(b.at-a.at)/b.cores;
  console.log(label,JSON.stringify({seconds:Math.round((b.at-a.at)/1000),cpuPercent:+cpu.toFixed(2),
    processes:b.count,[b.total?"rssSumMiB":"privateMiB"]:b.mib,handles:b.handles}));
}

export async function measurePlayback(pid,evaluate,audio) {
  const idle=await sample(pid);
  await delay(12000);
  const ready=await sample(pid);
  report("idle",idle,ready);
  const started=performance.now();
  await evaluate("(()=>{queue.clear(); for(let i=0;i<100;i++) queue.add(["+JSON.stringify(audio)+"]);startEntry(queue.order[0]);return true})()");
  let previous=ready, last=-1;
  const starts=[];
  while(performance.now()-started<400000) {
    const [index,state,position]=await evaluate("[queue.index,localPlayback?.state,localPlayback?.position]");
    if(state==="playing" && index>last && position>0){
      assert.equal(index,last+1);
      starts.push(performance.now()-started);
      last=index;
      if(index%20===1) {
        const current=await sample(pid);
        report("track-"+index,previous,current);
        previous=current;
      }
    }
    if(index===99 && state==="finished") break;
    await delay(80);
  }
  assert.equal(starts.length,100);
  assert.equal(await evaluate("localPlayback?.state"),"finished");
  const intervals=starts.slice(1).map((value,i)=>value-starts[i]).sort((a,b)=>a-b);
  report("finished",previous,await sample(pid));
  console.log("100 silent WAVs",JSON.stringify({firstMs:Math.round(starts[0]),
    medianIntervalMs:Math.round(intervals[49]),maxIntervalMs:Math.round(intervals.at(-1))}));
  await evaluate("controlPlayback('close')");
  await delay(8000);
  const end=await sample(pid);
  console.log("after close",JSON.stringify({[end.total?"rssSumMiB":"privateMiB"]:end.mib,handles:end.handles,processes:end.count}));
}
