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
 c.context.localPlayback.source="youtube";
 c.publish();
 c.press("next");
 assert.equal(c.actions.length,3);
 assert.equal(c.updates[2].status,"idle");
});
