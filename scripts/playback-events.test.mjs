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

test("volume adjustments preserve level across track switches without cancelling loading",async()=>{
  const controls=[];
  const elements={
    "local-seek":{min:0,max:1,value:0,style:{setProperty(){}},addEventListener(){},matches:()=>false},
    "local-volume":{min:0,max:1,value:0.35,valueAsNumber:0.35,style:{setProperty(){}},addEventListener(){},matches:()=>false},
    "local-toggle":{addEventListener(){},setAttribute(){},querySelector:()=>null,dataset:{}},
    "local-prev":{addEventListener(){}},
    "local-next":{addEventListener(){}},
    "local-close":{addEventListener(){}},
    "local-player":{hidden:false},
    "local-message":{textContent:""},
    "local-title":{textContent:""},
    "local-status":{textContent:""},
    "local-elapsed":{textContent:"0:00"},
    "local-duration":{textContent:"0:00"}
  };
  let resolvePlay;
  const context={
    window:{__TAURI__:{core:{Channel:class {constructor(){}}}},addEventListener(){}},
    document:{hidden:false,querySelectorAll:()=>[]},
    $:id=>elements[id],
    providers:{yandex_music:"Яндекс Музыка"},
    library:{tracks:[]},
    queue:{active:false,neighbor:()=>null},
    queueEvent(){},
    queueOwner:{login:"tester"},
    queueVolume:0.35,
    savedVolume:0.35,
    flow:null,
    scheduleQueueSave(){},
    updatePanel(){},
    setButtonIcon(){},
    message(){},
    publishMedia(){},
    togglePanel(){},
    setInterval(){},
    youtube:{active:false,close(){},open(){},send(){}},
    invoke:async(command,params)=>{
      if(command==="subscribe_playback") return;
      if(command==="playback"){
        controls.push(params.control);
        return {title:null,source:"local",state:"idle",volume:1,paused:true,finished:false};
      }
      if(command==="play_yandex"){
        return await new Promise(resolve=>{resolvePlay=resolve;});
      }
    }
  };
  runInNewContext(readFileSync(new URL("../player-gui/ui/playback.js",import.meta.url),"utf8"),context);
  await new Promise(setImmediate);
  assert.equal(context.queueVolume,0.35);
  const switching=context.playProvider({track_id:"123",title:"Track"},"yandex",0);
  await new Promise(setImmediate);
  await context.controlPlayback("volume",{value:0.2});
  assert.equal(context.queueVolume,0.2);
  resolvePlay({title:"Track",source:"yandex_music",state:"playing",volume:0.35,paused:false,finished:false});
  await switching;
  assert.equal(context.queueVolume,0.2);
  assert.deepEqual(controls.filter(c=>c.type==="volume").map(c=>c.value),[0.35,0.2,0.2]);
});
