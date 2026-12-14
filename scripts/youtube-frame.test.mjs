import {test} from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {runInNewContext} from "node:vm";

const bridge="https://com.byteown.player";
const host="http://tauri.localhost";
const id="M7lc1UVf-VE";
function run(path, context) {
  runInNewContext(readFileSync(new URL("../player-gui/"+path,import.meta.url),"utf8"),context);
}

test("only the current frame at the application origin can update playback",()=>{
  const events={}, calls=[], views=[];
  let frame;
  const holder={replaceChildren(node){frame=node;}};
  const context={
    window:{addEventListener(key,fn){events[key]=fn;}},
    document:{
      createElement:()=>({remove(){},setAttribute(){},contentWindow:{postMessage:(...args)=>calls.push(args)}}),
      addEventListener(){},querySelectorAll:()=>[],querySelector:()=>null
    },
    MutationObserver:class {},$:()=>holder,setTimeout:()=>1,clearTimeout(){},
    renderPlayback:(snap,err)=>views.push([snap && {...snap},err])
  };
  run("ui/youtube.js",context);
  const yt=runInNewContext("youtube",context);
  yt.open({title:"Song",track_id:id},0.3);
  const source=frame.contentWindow;
  const state={type:"state",state:1,position:2.5,duration:121,volume:0.3};
  events.message({source,origin:"https://other.invalid",data:state});
  events.message({source:{},origin:bridge,data:state});
  assert.equal(views.length,1);
  const deliver=data=>events.message({source,origin:bridge,data});
  deliver({type:"ready"});
  assert.equal(calls[0][0].id,id);
  assert.equal(calls[0][1],bridge);
  assert.equal(views.at(-1)[0].state,"loading");
  deliver(state);
  assert.equal(views.at(-1)[0].position,2.5);
  deliver({...state,state:0});
  assert.equal(views.at(-1)[0].finished,true);
  yt.open({title:"New song",track_id:id},0.3);
  deliver({type:"error",code:150});
  assert.equal(yt.active,true);
  events.message({source:frame.contentWindow,origin:bridge,data:{type:"error",code:101}});
  assert.equal(yt.active,false);
  assert.equal(views.at(-1)[0].state,"error");
  assert.match(views.at(-1)[1],/запретил/);
});

test("SDK events drive the clock and a hidden frame pauses",()=>{
  const events={}, replies=[], commands=[];
  const parent={postMessage:(data,target)=>{assert.equal(target,host);replies.push(data);}};
  const window={addEventListener(key,fn){events[key]=fn;}};
  const document={head:{append(){}},createElement:()=>({}),addEventListener(key,fn){events[key]=fn;}};
  let sdk;
  const YT={Player:class {
    constructor(_,options){sdk=options.events;}
    getPlayerState(){return 1;} getCurrentTime(){return 3;} getDuration(){return 180;}
    getVolume(){return 20;} isMuted(){return false;}
    pauseVideo(){commands.push("pause");} playVideo(){commands.push("play");}
  }};
  window.YT=YT;
  run("youtube-frame/frame.js",{window,parent,document,location:{origin:bridge},YT});
  window.onYouTubeIframeAPIReady();
  const load={source:parent,origin:host,data:{type:"load",id}};
  events.message({...load,origin:"https://other.invalid"});
  assert.equal(sdk,undefined);
  events.message(load);
  sdk.onReady();
  assert.equal(replies.at(-1).position,3);
  assert.deepEqual(commands,["play"]);
  document.hidden=true;
  events.visibilitychange();
  assert.deepEqual(commands,["play","pause"]);
  sdk.onError({data:153});
  assert.equal(replies.at(-1).code,153);
});
