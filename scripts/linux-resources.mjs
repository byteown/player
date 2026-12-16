import fs from "node:fs/promises";
import assert from "node:assert/strict";

// Linux /proc clocks use the same units for aggregate and per-process CPU.
// Ignore the two guest counters, already included in user/nice time.
export async function linuxSample(pid) {
  assert.ok(Number.isSafeInteger(pid) && pid>0);
  const total=(await fs.readFile("/proc/stat","utf8")).split("\n",1)[0]
    .trim().split(/\s+/).slice(1,9).reduce((sum,time)=>sum+Number(time),0);
  const children=new Map();
  const stats=new Map();
  for(const entry of await fs.readdir("/proc")) {
    if(!/^\d+$/.test(entry)) continue;
    try {
      const row=await fs.readFile("/proc/"+entry+"/stat","utf8");
      const fields=row.slice(row.lastIndexOf(")")+2).split(" ");
      const parent=Number(fields[1]);
      if(!children.has(parent)) children.set(parent,[]);
      children.get(parent).push(Number(entry));
      stats.set(Number(entry),Number(fields[11])+Number(fields[12]));
    } catch(error) {
      if(!["ENOENT","ESRCH","EACCES"].includes(error.code)) throw error;
    }
  }
  assert.ok(stats.has(pid),"Player exited before sampling");
  const tree=new Set([pid]);
  let cpu=0, rss=0, handles=0;
  for(const id of tree) {
    for(const child of children.get(id)??[]) tree.add(child);
    cpu+=stats.get(id);
    const status=await fs.readFile("/proc/"+id+"/status","utf8");
    const memory=status.match(/^VmRSS:\s+(\d+) kB/m);
    assert.ok(memory,"No RSS for process "+id);
    rss+=Number(memory[1]);
    handles+=(await fs.readdir("/proc/"+id+"/fd")).length;
  }
  return {at:performance.now(),count:tree.size,cpu,total,mib:+(rss/1024).toFixed(1),handles};
}
