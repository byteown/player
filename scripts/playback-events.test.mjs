import {test} from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {runInNewContext} from "node:vm";

test("background notifications refresh native state without touching a YouTube frame",async()=>{
  let channel;
  const calls=[];
  const element={addEventListener(){}};
  const context={
    window:{__TAURI__:{core:{Channel:class {constructor(){channel=this;}}}},addEventListener(){}},
    document:{hidden:true,querySelectorAll:()=>[]},
    $:()=>element, togglePanel(){},setInterval(){},
    youtube:{active:false,send:()=>assert.fail("Unexpected frame command")},
    invoke:async(command,params)=>{
      calls.push(command);
      if(command==="playback") assert.equal(params.control.type,"status");
      else assert.equal(params.events,channel);
    }
  };
  runInNewContext(readFileSync(new URL("../player-gui/ui/playback.js",import.meta.url),"utf8")+
    "\nrenderPlayback=()=>{};",context);
  await new Promise(setImmediate);
  assert.deepEqual(calls,["subscribe_playback","playback"]);
  channel.onmessage();
  channel.onmessage();
  await new Promise(setImmediate);
  assert.equal(calls.length,3);
  context.youtube.active=true;
  channel.onmessage();
  assert.equal(calls.length,3);
});
