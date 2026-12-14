// Executed inside a disposable WebView2 test profile via windows-smoke.mjs.
// This deliberately separates projection/layout time from network and native IPC.
export async function measureLibrary(size) {
  const prior = library;
  const priorBusy = busy;
  const search = $("search");
  const initialQuery = search.value;
  const metrics = {size};
  const frame = () => new Promise(resolve=>requestAnimationFrame(resolve));
  const measure = fn=>{
    const start = performance.now();
    fn();
    void $("tracks").offsetHeight;
    return +(performance.now()-start).toFixed(2);
  };
  busy = true;
  try {
    const recordings=Array.from({length:size},(_,i)=>({sources:[{
      imported:true,own:false,track:{
        source:{kind:"remote",service:"youtube",track_id:String(i).padStart(11,"0")},
        metadata:{title:"Трек "+(size-i),artists:["Группа "+(i%71)],album:"Альбом "+(i%10),duration_ms:120000+i}
      }
    }]}));
    metrics.project=measure(()=>setLibrary({...prior,tracks:[],recordings,hidden:[],settings:{sort:"oldest"}},true));
    await frame();
    const searches=[];
    for (let i=0;i<23;i++){
      const elapsed=measure(()=>{
        search.value="альбом "+i%10;
        search.dispatchEvent(new Event("input"));
      });
      if(i>=3) searches.push(elapsed);
      if(i%5===0) await frame();
    }
    metrics.searchMedian=searches.sort((a,b)=>a-b)[10];
    metrics.searchMax=searches.at(-1);
    search.value="";
    metrics.sortTitle=measure(()=>{library.settings.sort="title";render();});
    metrics.visibleRows=$("tracks").childElementCount;
    if (queue.items.length) throw new Error("Queue fixture must be empty");
    try {
      for (const row of currentRows(library)) queue.add(row.sources);
      metrics.queueOpen=measure(()=>$("open-queue").click());
      metrics.queueRows=$("queue-list").childElementCount;
      if (size>100) {
        $("queue-forward").click();
        metrics.nextPage=$("queue-range").textContent;
      }
    } finally {
      queueDialog.close();
      queue.clear();
      drawQueue(false);
    }
    const container=$("workspace");
    const times=[];
    let before=await frame();
    for(let i=0;i<20;i++){
      container.scrollTop+=120;
      const now=await frame();
      times.push(now-before);
      before=now;
    }
    metrics.scrollFrameMedian=+times.sort((a,b)=>a-b)[10].toFixed(2);
    metrics.scrollFrameMax=+times.at(-1).toFixed(2);
    metrics.scrolled=container.scrollTop;
    container.scrollTop=0;
    return metrics;
  } finally {
    busy=priorBusy;
    search.value=initialQuery;
    setLibrary(prior,true);
  }
}
