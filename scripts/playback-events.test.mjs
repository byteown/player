import {test} from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {runInNewContext} from "node:vm";

test("background notifications refresh native state",async()=>{
  let channel;
  const calls=[];
  const element={addEventListener(){}};
  const context={
    window:{__TAURI__:{core:{Channel:class {constructor(){channel=this;}}}},addEventListener(){}},
    document:{hidden:true,querySelectorAll:()=>[]},
    $:()=>element, togglePanel(){},setInterval(){},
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
  context.document.hidden=false;
  channel.onmessage();
  await new Promise(setImmediate);
  assert.equal(calls.length,4);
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

test("queue preserves specific playback error instead of overwriting with no-sources notice",async()=>{
  const messages=[];
  const noop=()=>{};
  const stubEl=()=>({
    hidden:false,disabled:false,textContent:"",value:0,valueAsNumber:0,min:0,max:1,
    dataset:{},style:{setProperty:noop},classList:{add:noop,remove:noop,contains:()=>false},
    addEventListener:noop,setAttribute:noop,querySelector:()=>null,matches:()=>false,
    replaceChildren:noop,showModal:noop,close:noop
  });
  const elements=new Map();
  const context={
    window:{__TAURI__:{core:{Channel:class {constructor(){}}}},addEventListener:noop},
    document:{hidden:false,querySelectorAll:()=>[]},
    $:id=>{if(!elements.has(id)) elements.set(id,stubEl()); return elements.get(id);},
    providers:{yandex_music:"Яндекс Музыка"},
    providerCommands:{yandex_music:"yandex"},
    embeddedProviders:new Set(["yandex_music"]),
    guestMode:false,
    library:{tracks:[]},
    flow:null,
    stopFlow:noop,
    queueOwner:{login:"tester"},
    queueVolume:1,
    savedVolume:1,
    resumeEntry:null,
    resumePosition:0,
    queuePosition:0,
    scheduleQueueSave:noop,
    checkpointQueue:noop,
    updatePanel:noop,
    setButtonIcon:noop,
    publishMedia:noop,
    togglePanel:noop,
    setInterval:noop,
    setTimeout,
    queueMicrotask,
    localTime:s=>String(s),
    message:(id,text="")=>messages.push({id,text}),
    invoke:async(command)=>{
      if(command==="subscribe_playback") return;
      if(command==="playback") return {title:null,source:"local",state:"idle",volume:1,paused:true,finished:false};
      if(command==="play_yandex") throw "Подключи аккаунт Яндекс Музыки в настройках Player.";
    }
  };
  runInNewContext(
    readFileSync(new URL("../player-gui/ui/queue-model.js",import.meta.url),"utf8")+"\n"+
    readFileSync(new URL("../player-gui/ui/queue.js",import.meta.url),"utf8")+"\n"+
    readFileSync(new URL("../player-gui/ui/playback.js",import.meta.url),"utf8")+"\n"+
    "this.__queue = queue;",
    context
  );
  const entry=context.__queue.add([{service:"yandex_music",track_id:"12345",title:"Test Track"}]);
  context.startEntry(entry);
  await new Promise(resolve=>setTimeout(resolve,20));
  const libMessages=messages.filter(m=>m.id==="library-message"&&m.text);
  assert.equal(libMessages.at(-1)?.text,"Подключи аккаунт Яндекс Музыки в настройках Player.");
});

test("recent volume adjustment ignores stale status poll snap-back",async()=>{
  const noop=()=>{};
  const elements={
    "local-seek":{min:0,max:1,value:0,style:{setProperty:noop},addEventListener:noop,matches:()=>false},
    "local-volume":{min:0,max:1,value:0.8,valueAsNumber:0.8,style:{setProperty:noop},addEventListener:noop,matches:()=>false},
    "local-toggle":{addEventListener:noop,setAttribute:noop,querySelector:()=>null,dataset:{}},
    "local-prev":{addEventListener:noop},
    "local-next":{addEventListener:noop},
    "local-close":{addEventListener:noop},
    "local-player":{hidden:false},
    "local-message":{textContent:""},
    "local-title":{textContent:""},
    "local-status":{textContent:""},
    "local-elapsed":{textContent:"0:00"},
    "local-duration":{textContent:"0:00"}
  };
  let statusCalls=0;
  const context={
    window:{__TAURI__:{core:{Channel:class {constructor(){}}}},addEventListener:noop},
    document:{hidden:false,querySelectorAll:()=>[]},
    $:id=>elements[id],
    providers:{yandex_music:"Яндекс Музыка"},
    library:{tracks:[]},
    queue:{active:false,neighbor:()=>null},
    queueEvent:noop,
    queueOwner:{login:"tester"},
    queueVolume:0.8,
    savedVolume:0.8,
    flow:null,
    scheduleQueueSave:noop,
    updatePanel:noop,
    setButtonIcon:noop,
    message:noop,
    publishMedia:noop,
    togglePanel:noop,
    setInterval:noop,
    invoke:async(command)=>{
      if(command==="subscribe_playback") return;
      if(command==="playback") {
        statusCalls++;
        return {title:"Track",source:"yandex_music",state:"playing",volume:statusCalls===1?0.8:0.8,paused:false,finished:false};
      }
    }
  };
  runInNewContext(readFileSync(new URL("../player-gui/ui/playback.js",import.meta.url),"utf8"),context);
  await new Promise(setImmediate);
  await context.controlPlayback("volume",{value:0.25});
  assert.equal(context.queueVolume,0.25);
  await context.refreshPlayback();
  assert.equal(context.queueVolume,0.25);
  assert.equal(elements["local-volume"].value,0.25);
});
