import {test} from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {runInNewContext} from "node:vm";

const Flow=runInNewContext(readFileSync(new URL("../player-gui/ui/flow-model.js",import.meta.url),"utf8")+
  "\nDiscoveryFlow",{sourceKey:t=>t.service+"/"+t.track_id});
const make=(id,artist="A",service="yandex_music")=>({track_id:String(id),artist,title:"Title "+id,service,eligible:true});
const rows=[{sources:[make(1)]},{sources:[make(2,"B","yandex_music")]},
 {sources:[make(3,"C","spotify")]},{sources:[make(4,"Hidden")],hidden:true}];
const create=(mode="familiar")=>new Flow(rows,mode,new Set(["yandex_music","spotify"]),()=>0);
const seed={artist:"a",service:"yandex_music"};
test("modes prefer different artists, without duplicates, hidden or unavailable records",()=>{
 for(const mode of ["familiar","explore"]){
   const f=create(mode);
   assert.equal(f.seeds.length,2);
   f.offer(seed,[make(1),{...make(1),track_id:"another"},make(4,"Hidden"),make(10),make(10),make(11,"New"),
     {...make(12),eligible:false},make(13,"A","spotify")]);
   assert.equal(f.pool.length,2);
   const item=f.take();
   assert.equal(item.artist,mode==="explore"?"new":"a");
   f.started(item);
   assert.notEqual(f.take().artist,item.artist);
   assert.equal(f.take(),null);
 }
});
test("feedback is transient, one skip is neutral and repeated early skips expire",()=>{
 const f=create();
 const item={artist:"a",seed:"a"};
 const before=f.score(item);
 f.feedback(item,"skip",5,160);
 assert.equal(f.score(item),before);
 f.feedback(item,"skip",6,160);
 f.feedback(item,"skip",7,160);
 assert.ok(f.score(item)<before);
 f.step+=4;
 assert.equal(f.score(item),before);
 f.feedback(item,"less",30,160);
 assert.ok(f.score(item)<before);
 const fresh=create();
 assert.equal(fresh.score(item),before);
 fresh.feedback(item,"like",30,160);
 assert.ok(fresh.score(item)>before);
});
test("avoids consecutive artists and bounds requests after provider failure",()=>{
 const f=create();
 f.offer(seed,[make(20),make(21),make(22,"New")]);
 const current=f.take(); f.started(current);
 assert.equal(f.take().artist,"new");
 f.failedServices.add("yandex_music");
 assert.equal(f.seed(),null);
 const large=new Flow(Array.from({length:200},(_,i)=>({sources:[make(i,String(i))]})),"explore",new Set(["yandex_music"]));
 assert.equal(large.seeds.length,12);
});

test("a real adapter response shape starts discovery without consuming the ordinary queue",async()=>{
 const events={},nodes={},plays=[],likes=[],messages=[];
 const queue={active:true,current:{key:42}};
 const ctx={DiscoveryFlow:Flow,library:{},busy:false,choosingAudio:false,guestMode:false,
   embeddedProviders:new Set(["yandex_music"]),currentRows:()=>rows,queue,queueRun:{},queuePosition:5,resumeEntry:null,resumePosition:0,
   queueVolume:0.6,localPlayback:null,playbackAction:0,queueMicrotask,
   lastSwitch:Promise.resolve(),providerCommands:{yandex_music:"yandex"},renderPlayback(){},
   message:(_,text)=>messages.push(text),playProvider:async track=>plays.push(track),
   change:async(_,args)=>{likes.push(args);return true;},
   invoke:async cmd=>cmd==="flow_candidates"?[{
     source:{kind:"remote",service:"yandex_music",track_id:"candidate"},
     metadata:{title:"Fresh",artists:["New"],cover_url:"https://avatars.yandex.net/c"}}]:null,
   $:id=>nodes[id]??={value:"explore",addEventListener:(_,fn)=>events[id]=fn}
 };
 const api=runInNewContext(readFileSync(new URL("../player-gui/ui/flow.js",import.meta.url),"utf8")+
   "\n;({flowEvent,stopFlow})",ctx);
 ctx.controlPlayback=async()=>api.stopFlow();
 events["start-flow"]();
 await new Promise(resolve=>setImmediate(resolve));
 assert.equal(plays.length,1);
 assert.equal(plays[0].title,"Fresh");
 assert.equal(plays[0].cover,"https://avatars.yandex.net/c");
 assert.equal(queue.current.key,42);
 await events["flow-like"]();
 assert.equal(likes.length,0);
 api.flowEvent({state:"playing"});
 await events["flow-like"]();
 assert.equal(likes[0].track.track_id,"candidate");
 api.flowEvent({state:"finished"});
 await new Promise(resolve=>setImmediate(resolve));
 assert.match(messages.at(-1),/закончились/);
 assert.equal(queue.current.key,42);
});
