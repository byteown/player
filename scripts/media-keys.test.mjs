import {test} from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {runInNewContext} from "node:vm";

function controls(){
  let channel;
  const actions=[], updates=[],events={};
  const context={
    localPlayback:{source:"local",title:"Music",state:"playing"},
    window:{__TAURI__:{core:{Channel:class {constructor(){channel=this;}}}},
      addEventListener:(key,handler)=>{events[key]=handler;}},
    $:id=>({disabled:id==="local-prev"}),
    invoke:async(command,params)=>{if(command==="update_media") updates.push(params);return true;},
    controlPlayback:action=>actions.push(action)
  };
  const publish=runInNewContext(readFileSync(new URL("../player-gui/ui/media-keys.js",import.meta.url),"utf8")+
    "\n;publishMedia",context);
  return {context,events,updates,actions,publish:()=>publish(context.localPlayback),press:key=>channel.onmessage(key)};
}

test("publishes actual state changes and ignores redundant or unavailable actions", async()=>{
 const c=controls();
 await c.events.DOMContentLoaded();
 await new Promise(setImmediate);
 c.publish();
 assert.equal(c.updates.length,1);
 c.press("play");
 c.press("previous");
 assert.equal(c.actions.length,0);
 c.press("pause");
 c.context.localPlayback.state="paused";
 c.publish();
 c.press("play");
 c.press("next");
 assert.deepEqual(c.actions,["toggle_pause","toggle_pause","next"]);
 assert.equal(c.updates[1].status,"paused");
 await new Promise(setImmediate);
 c.context.localPlayback.source="youtube";
 c.publish();
 c.press("next");
 assert.equal(c.actions.length,3);
 assert.equal(c.updates[2].status,"idle");
});

test("serializes slow platform updates and clears controls when switching to YouTube",async()=>{
  const c=controls();
  let finish;
  c.context.invoke=(command,update)=>{
    if(command==="subscribe_media") return true;
    c.updates.push(update);
    return new Promise(resolve=>{finish=resolve;});
  };
  await c.events.DOMContentLoaded();
  await new Promise(setImmediate);
  c.context.localPlayback.state="paused";
  c.publish();
  c.context.localPlayback.source="youtube";
  c.publish();
  assert.equal(c.updates.length,1);
  finish(true);
  await new Promise(setImmediate);
  assert.deepEqual(c.updates.map(u=>u.status),["playing","idle"]);
  assert.equal(c.updates[1].title,"");
  finish(false);
});

test("focused keys work on bus failure, retry is bounded and native controls take over",async()=>{
  const c=controls();
  let now=100;
  c.context.Date={now:()=>now};
  c.context.invoke=async(command,update)=>{
    if(command==="subscribe_media") return true;
    c.updates.push(update);
    if(c.updates.length===1) throw Error("offline");
    return true;
  };
  await c.events.DOMContentLoaded();
  await new Promise(setImmediate);
  const press=(key,repeat=false)=>c.events.keydown({key,repeat,preventDefault(){}});
  press("MediaPause",true);
  press("MediaPause");
  press("MediaTrackPrevious");
  press("MediaTrackNext");
  c.publish();
  assert.equal(c.updates.length,1);
  now+=5100;
  c.publish();
  await new Promise(setImmediate);
  assert.equal(c.updates.length,2);
  press("MediaStop");
  assert.deepEqual(c.actions,["toggle_pause","next"]);
});
