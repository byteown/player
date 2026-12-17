import {test} from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {runInNewContext} from "node:vm";

const Queue=runInNewContext(readFileSync(new URL("../player-gui/ui/queue-model.js",import.meta.url),"utf8")+"\nPlaybackQueue");
test("manual navigation ignores repeat-one and the ordinary queue terminates",()=>{
  const q = new Queue();
  assert.equal(q.neighbor(1),null);
  const a=q.add(["spotify"]),b=q.add(["local"]),c=q.add(["yandex_music"]);
  q.select(c);
  assert.equal(q.neighbor(1,true),null);
  q.cycleRepeat();
  assert.equal(q.neighbor(1,true),a);
  q.cycleRepeat();
  assert.equal(q.neighbor(1,true),c);
  assert.equal(q.neighbor(-1),b);
  assert.equal(q.neighbor(1),null);
  q.clear();
  assert.equal(q.active,false);
});
test("shuffle preserves the played prefix and follows the exact occurrence",()=>{
  const q=new Queue(()=>0);
  const a=q.add(["spotify"]),b=q.add(["spotify"]),c=q.add(["local"]),d=q.add(["yandex_music"]);
  q.select(b);
  q.setShuffle(true);
  assert.equal(q.neighbor(-1),a);
  assert.equal(q.neighbor(1),d);
  const next=q.add(["yandex_music"],true);
  assert.equal(q.neighbor(1),next);
  q.setShuffle(false);
  assert.equal(q.neighbor(1),next);
  q.remove(next);
  assert.equal(q.neighbor(1),c);
  q.move(b,1);
  assert.equal(q.current,b);
  assert.equal(q.neighbor(-1),c);
  q.remove(a);
  assert.equal(q.current,b);
  q.remove(b);
  assert.equal(q.current,null);
  assert.equal(q.select(b),false);
});

function controller() {
  const starts=[],messages=[], elements=new Map();
  const context={
    PlaybackQueue:Queue,guestMode:false,choosingAudio:false,
    flow:null,stopFlow(){},resumeEntry:null, resumePosition:0, queuePosition:0, queueVolume:1,
    scheduleQueueSave(){},checkpointQueue(){},publishMedia(){},localPlayback:null,
    providerCommands:{spotify:"spotify",yandex_music:"yandex"},
    embeddedProviders:new Set(["spotify","yandex_music"]),
    playProvider:track=>starts.push(track.service),
    controlPlayback:()=>{}, message:(_,text)=>messages.push(text),
    $:id=>{if(!elements.has(id))elements.set(id,{addEventListener(){},setAttribute(){}});return elements.get(id);},
    queueMicrotask,setTimeout
  };
  const app=runInNewContext(readFileSync(new URL("../player-gui/ui/queue.js",import.meta.url),"utf8")+
    "\n;({queue,libraryPlayback,startEntry,playLibraryTrack,toggleShuffle,cycleRepeat,queueEvent,clearQueue,getActiveDeck:()=>activeDeck})",context);
  return {...app,starts,messages};
}
const tick=()=>new Promise(resolve=>setTimeout(resolve,10));
test("uses alternate sources, advances once on confirmed finish and ignores stale work",async()=>{
 const {queue,startEntry,queueEvent,starts,clearQueue}=controller();
 const first=queue.add([{service:"spotify"},{service:"yandex_music"}]);
 queue.add([{service:"spotify"}]);
 queue.add([{service:"local"}]);
 startEntry(first);
 queueEvent({state:"loading"});
 queueEvent({state:"buffering"});
 assert.deepEqual(starts,["spotify"]);
 queueEvent({state:"error"});
 await tick();
 assert.deepEqual(starts,["spotify","yandex_music"]);
 queueEvent({state:"finished"});
 queueEvent({state:"finished"});
 await tick();
 assert.deepEqual(starts,["spotify","yandex_music","spotify"]);
 queueEvent({state:"finished"});
 clearQueue();
 await tick();
 assert.equal(starts.length,3);
});
test("all failures stop even with repeat-all",async()=>{
 const {queue,startEntry,queueEvent,starts}=controller();
 queue.add([{service:"spotify"}]);
 queue.add([{service:"yandex_music"}]);
 queue.cycleRepeat();
 startEntry(queue.order[0]);
 queueEvent({state:"error"});
 await tick();
 queueEvent({state:"error"});
 await tick();
 assert.deepEqual(starts,["spotify","yandex_music"]);
 assert.equal(queue.active,false);
});

test("queue roundtrip preserves shuffle, cursor and duplicates without exposing file paths",()=>{
 const q = new Queue(()=>0);
 const file={service:"local",track_id:"opaque",title:"test.wav",path:"private"};
 const a=q.add([file]);
 q.add([file]);
 q.add([{service:"spotify",track_id:"id",title:"song"}]);
 q.select(a);
 q.setShuffle(true);
 q.cycleRepeat();
 const data=q.snapshot(24,0.3);
 assert.equal(JSON.stringify(data).includes("private"),false);
 const restored=new Queue();
 restored.restore(data);
 assert.equal(restored.neighbor(1).sources[0].service,"spotify");
 assert.deepEqual(restored.snapshot(24,0.3),data);
});

test("playLibraryTrack plays collection without mutating manual queue and syncs shuffle/repeat",async()=>{
  const {queue,libraryPlayback,playLibraryTrack,toggleShuffle,cycleRepeat,queueEvent,clearQueue,starts,getActiveDeck}=controller();
  const qEntry=queue.add([{service:"spotify",track_id:"q1",title:"Queued"}]);
  const rowA={track:{service:"yandex_music",track_id:"a1",title:"A"},sources:[{service:"yandex_music",track_id:"a1",title:"A"}]};
  const rowB={track:{service:"spotify",track_id:"b1",title:"B"},sources:[{service:"spotify",track_id:"b1",title:"B"}]};

  playLibraryTrack([rowA,rowB],rowB,rowB.track);
  assert.equal(getActiveDeck(),libraryPlayback);
  assert.equal(queue.order.length,1);
  assert.equal(queue.order[0],qEntry);
  assert.equal(queue.active,false);
  assert.deepEqual(starts,["spotify"]);

  toggleShuffle();
  cycleRepeat();
  assert.equal(queue.shuffle,true);
  assert.equal(libraryPlayback.shuffle,true);
  assert.equal(queue.repeat,"all");
  assert.equal(libraryPlayback.repeat,"all");

  queueEvent({state:"finished"});
  await tick();
  assert.deepEqual(starts,["spotify","yandex_music"]);

  clearQueue();
  assert.equal(queue.order.length,0);
  assert.equal(getActiveDeck(),libraryPlayback);
  assert.equal(libraryPlayback.active,true);
});
