import {test} from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {runInNewContext} from "node:vm";
import {performance} from "node:perf_hooks";

const code=readFileSync(new URL("../player-gui/ui/recordings.js",import.meta.url),"utf8");
const {libraryRows,visibleRows}=runInNewContext(code+"\n;({libraryRows,visibleRows})",{
  embeddedProviders:new Set(["yandex_music"]),
  providers:{spotify:"Spotify",yandex_music:"Яндекс Музыка"},
  trackCompare:new Intl.Collator("ru",{numeric:true,sensitivity:"base"})
});
function entry(service,id,own=false){
 return {track:{source:{kind:"remote",service,track_id:String(id)},metadata:{
     title:"Песня "+id,artists:["Группа"],album:"Альбом "+(id%10),duration_ms:200000+id
 }},own,imported:true};
}

test("filters and chooses the liked source without losing alternate sources",()=>{
 const a=entry("spotify",1,true), b=entry("yandex_music",1);
 const view={recordings:[{sources:[a,b]}],hidden:[]};
 const rows=libraryRows(view);
 assert.equal(visibleRows(rows,"all","альбом","title")[0].track.service,"yandex_music");
 assert.equal(visibleRows(rows,"own","","newest")[0].track.service,"spotify");
 assert.equal(visibleRows(rows,"spotify","","artist")[0].sources.length,2);
 assert.equal(visibleRows(rows,"yandex_music","","duration").length,1);
 view.hidden=[a.track.source];
 assert.equal(visibleRows(libraryRows(view),"all","","title").length,0);
 assert.equal(visibleRows(libraryRows(view),"hidden","","title").length,1);
});

test("supports guest rows without metadata",()=>{
 const rows=libraryRows({tracks:[{title:"Local",artist:"",service:"yandex_music",track_id:"x"}]});
 assert.equal(visibleRows(rows,"all","loc","album")[0].track.own,true);
});

test("projects, searches and sorts synthetic libraries",()=>{
 for(const size of [100,1000,10000,50000]){
   const view={recordings:Array.from({length:size},(_,id)=>({sources:[entry("spotify",id)]})),hidden:[]};
   const start=performance.now();
   const rows=libraryRows(view);
   const mapped=performance.now();
   const filtered=visibleRows(rows,"all","альбом 3","title");
   const searched=performance.now();
   assert.equal(filtered.length,size/10);
   assert.equal(visibleRows(rows,"all","","duration")[0].track.duration,200000);
   console.log(size,"map",Math.round(mapped-start),"ms; search + title",Math.round(searched-mapped),"ms; duration sort",Math.round(performance.now()-searched),"ms");
 }
});

test("search retains the sorted order and invalidates on filter and snapshot changes",()=>{
 const rows=libraryRows({recordings:[3,1,2].map(n=>({sources:[entry("spotify",n,n===1)]})),hidden:[]});
 const sorted=visibleRows(rows,"all","","title");
 assert.equal(visibleRows(rows,"all","песня 2","title")[0],sorted[1]);
 assert.equal(visibleRows(rows,"all","","title"),sorted);
 assert.equal(visibleRows(rows,"own","","title").length,1);
 assert.equal(visibleRows(rows,"all","","newest")[0].track.track_id,"2");
 assert.equal(visibleRows(rows.slice(0,1),"all","","newest")[0].track.track_id,"3");
});

test("cover falls back to another source, then artwork, and resets on reuse",()=>{
 const a=entry("spotify",1), b=entry("yandex_music",1);
 a.track.metadata.cover_url="https://i.scdn.co/image/a";
 b.track.metadata.cover_url="https://avatars.yandex.net/c";
 const row=libraryRows({recordings:[{sources:[a,b]}],hidden:[]})[0];
 const bind=runInNewContext(code+"\n;bindCover",{});
 const image={dataset:{},getAttribute(){return this.src;}};
 bind(image,row.sources[0]);
 assert.equal(image.src,a.track.metadata.cover_url);
 image.onerror();
 assert.equal(image.src,b.track.metadata.cover_url);
 image.onerror();
 assert.equal(image.src,"artwork.svg");
 bind(image,row.sources[1],false);
 assert.equal(image.src,b.track.metadata.cover_url);
 bind(image,null,false);
 assert.equal(image.src,"artwork.svg");
});

test("retired sources are absent from old snapshots without hiding a playable match",()=>{
 const old=entry("youtube",42), song=entry("spotify",7);
 const rows=libraryRows({recordings:[{sources:[old]},{sources:[old,song]}],hidden:[old.track.source]});
 assert.equal(rows.length,1);
 assert.equal(rows[0].track.service,"spotify");
 assert.equal(rows[0].hidden,false);
 assert.equal(libraryRows({tracks:[{service:"youtube",track_id:"legacy"}]}).length,0);
});

test("late local artwork never replaces a newer track or a signed-out panel",async()=>{
 const panel=readFileSync(new URL("../player-gui/ui/panel.js",import.meta.url),"utf8");
 const requests=[];
 const show=runInNewContext(code+"\n"+panel+"\n;showPlayingCover",{
   window:{addEventListener(){}},queueOwner:{login:"fixture"},
   invoke:(cmd,args)=>new Promise(resolve=>requests.push({cmd,args,resolve}))
 });
 const image={dataset:{},getAttribute(){return this.src;}};
 const first={service:"local",track_id:"one"}, second={service:"local",track_id:"two"};
 show(image,first);
 show(image,first);
 show(image,second);
 assert.equal(requests.length,2);
 assert.equal(requests[0].cmd,"local_cover");
 assert.equal(requests[0].args.login,"fixture");
 requests[1].resolve("data:image/png;base64,second");
 requests[0].resolve("data:image/png;base64,first");
 await new Promise(setImmediate);
 assert.equal(image.src,"data:image/png;base64,second");
 show(image,first);
 show(image,null);
 requests[2].resolve("data:image/png;base64,first");
 await new Promise(setImmediate);
 assert.equal(image.src,"artwork.svg");
});

test("remote_cover fallback recovers failed CDN cover and ignores stale row reuse",async()=>{
 const requests=[];
 const bind=runInNewContext(code+"\n;bindCover",{
   invoke:(cmd,args)=>new Promise(resolve=>requests.push({cmd,args,resolve}))
 });
 const image={dataset:{},getAttribute(){return this.src;}};
 const trackA={service:"yandex_music",track_id:"1",cover:"https://avatars.yandex.net/a/200x200"};
 const trackB={service:"yandex_music",track_id:"2",cover:"https://avatars.yandex.net/b/200x200"};
 bind(image,trackA,false);
 assert.equal(image.src,trackA.cover);
 image.onerror();
 assert.equal(requests.length,1);
 assert.equal(requests[0].cmd,"remote_cover");
 assert.equal(requests[0].args.url,trackA.cover);
 requests[0].resolve("data:image/jpeg;base64,abc");
 await new Promise(setImmediate);
 assert.equal(image.src,"data:image/jpeg;base64,abc");

 bind(image,trackB,false);
 image.onerror();
 bind(image,trackA,false);
 requests[1].resolve("data:image/jpeg;base64,stale");
 await new Promise(setImmediate);
 assert.equal(image.src,trackA.cover);
});
