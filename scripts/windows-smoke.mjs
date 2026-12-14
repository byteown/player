import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {once} from "node:events";
import fs from "node:fs/promises";
import net from "node:net";
import os from "node:os";
import path from "node:path";
if (process.platform !== "win32") throw new Error("Run this smoke test on Windows");
const profile=process.argv.includes("--release")?"release":"debug";
const guiPath=process.argv.find(arg=>arg.startsWith("--gui="))?.slice(6)
  ?? "target/"+profile+"/player-gui.exe";
await fs.access(guiPath);
const verifyVideo = process.argv.includes("--youtube");
const dir = await fs.mkdtemp(path.join(os.tmpdir(),"player-webview-smoke-"));
const sleep = ms => new Promise(resolve => setTimeout(resolve,ms));
async function freePort(){
  const s = net.createServer();
  s.listen(0,"127.0.0.1");
  await once(s,"listening");
  const {port} = s.address();
  await new Promise(resolve => s.close(resolve));
  return port;
}
async function waitFor(fn, timeout = 25000){
  const deadline=Date.now()+timeout;
  do {
    const value=await fn().catch(()=>null);
    if(value) return value;
    await sleep(140);
  } while(Date.now()<deadline);
  throw new Error("Timed out waiting for fixture");
}
const origin = "http://127.0.0.1:" + await freePort();
const inspect=await freePort();
const account = {login:"smoke",password:"temporary smoke fixture only"};
const startServer = () => spawn("target/"+profile+"/player-server.exe",["serve"],{
  env:{...process.env,PLAYER_SERVER_ADDR:new URL(origin).host,PLAYER_SERVER_DB:path.join(dir,"server.sqlite3")},
  stdio:"ignore", windowsHide:true
});
let backend = startServer();
let gui, ws;
try {
  await waitFor(async () => (await fetch(origin+"/health")).status===204);
  const credentials=await fetch(origin+"/v1/accounts",{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify(account)});
  assert.equal(credentials.status,201);
  const {token}=await credentials.json();
  const added=await fetch(origin+"/v2/imports",{
    method:"PUT",headers:{"content-type":"application/json",authorization:"Bearer "+token},
    body:JSON.stringify({base_revision:0,connection:{service:"spotify",account_id:"smoke-provider",display_name:"Test Spotify"},tracks:[
      {source:{kind:"remote",service:"spotify",track_id:"abcdef0123456789012345"},metadata:{title:"Zenith",artists:["S"],album:"Nightfall",duration_ms:182000}},
      {source:{kind:"remote",service:"spotify",track_id:"abcdef0123456789012346"},metadata:{title:"Amber",artists:["T"]}}]})
  });
  assert.equal(added.status,200);
  const second=await fetch(origin+"/v2/imports",{
    method:"PUT",headers:{"content-type":"application/json",authorization:"Bearer "+token},
    body:JSON.stringify({base_revision:1,connection:{service:"yandex_music",account_id:"smoke-yandex",display_name:"Test Yandex"},tracks:[
      {source:{kind:"remote",service:"yandex_music",track_id:"12345"},metadata:{title:"Zenith",artists:["S"],album:"Nightfall",duration_ms:182400}}]})
  });
  assert.equal(second.status,200);
  const env = {...process.env,
    PLAYER_GUI_SERVER_URL:origin,PLAYER_GUI_GUEST_DB:path.join(dir,"guest.sqlite3"),
    PLAYER_GUI_ACCOUNT_DB:path.join(dir,"cache.sqlite3"),PLAYER_GUI_SESSION_NAMESPACE:"desktop-check-"+inspect,
    WEBVIEW2_USER_DATA_FOLDER:path.join(dir,"profile"),
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:"--mute-audio --remote-debugging-address=127.0.0.1 --remote-debugging-port="+inspect
  };
  delete env.PLAYER_YOUTUBE_CLIENT_ID;
  delete env.PLAYER_YOUTUBE_CLIENT_SECRET;
  delete env.PLAYER_SPOTIFY_CLIENT_ID;
  delete env.PLAYER_YANDEX_CLIENT_ID;
  delete env.PLAYER_YANDEX_CLIENT_SECRET;
  let next=0;
  const responses=new Map();
  async function launch(){
    gui=spawn(guiPath,[],{env,stdio:"ignore"});
    const tab=await waitFor(async () => (await (await fetch("http://127.0.0.1:"+inspect+"/json/list")).json()).find(x=>x.type==="page"&&x.webSocketDebuggerUrl));
    ws=new WebSocket(tab.webSocketDebuggerUrl);
    await once(ws,"open");
    ws.addEventListener("message",e=>{
      const packet=JSON.parse(e.data); const handler=responses.get(packet.id);
      if (handler) {responses.delete(packet.id); handler(packet);}
    });
  }
  await launch();
  async function cdp(method,params={}) {
    const id=++next;
    const packet=await new Promise((resolve,reject)=>{
      const timeout=setTimeout(()=>{responses.delete(id);reject(new Error(`CDP timeout: ${method}`));},process.argv.includes("--measure")?45000:5000);
      responses.set(id,packet=>{clearTimeout(timeout);resolve(packet);});
      ws.send(JSON.stringify({id,method,params}));
    });
    if(packet.error)throw new Error(packet.error.message);
    return packet.result;
  }
  async function capture(name) {
    if (!process.argv.includes("--screens")) return;
    await sleep(230);
    const {data}=await cdp("Page.captureScreenshot",{format:"png"});
    await fs.writeFile(path.join(dir,name+".png"),Buffer.from(data,"base64"));
  }
  async function evaluate(expression){
    const value=await cdp("Runtime.evaluate",{expression,returnByValue:true,awaitPromise:true});
    if(value.exceptionDetails)throw new Error("UI evaluation failed");
    return value.result.value;
  }
  await waitFor(()=>evaluate("document.querySelector('#signin')?.hidden === false"));
  const click = selector => evaluate("document.querySelector("+JSON.stringify(selector)+").click()");
  async function restartClient() {
    ws.close();
    const stopped=once(gui,"exit");
    gui.kill();
    await stopped;
    await waitFor(async ()=>fetch("http://127.0.0.1:"+inspect+"/json/list").then(()=>false,()=>true));
    await launch();
  }
  await capture("signin");
  if (process.argv.includes("--register")) {
    await click("#toggle-auth");
    await evaluate("(()=>{const f=signinForm.elements;f.login.value='new-listener';f.confirmation.value=f.password.value="+JSON.stringify(account.password)+";signinForm.requestSubmit()})()");
    await waitFor(()=>evaluate("!busy && queueOwner?.ready && !guestMode && library?.tracks.length===0"));
    assert.equal(await evaluate("queueOwner.login"),"new-listener");
    await click("#open-settings");
    await click("#signout");
    await waitFor(()=>evaluate("!busy && !document.querySelector('#signin').hidden"));
    console.log("New account registered via WebView2");
  }
  if (process.argv.includes("--screens")) {
    await evaluate("document.querySelector('#toggle-auth').click()");
    await capture("register");
    await evaluate("document.querySelector('#toggle-auth').click()");
  }
  const login = () => evaluate("(()=>{ const f=document.querySelector('#signin-form');f.elements.login.value="+JSON.stringify(account.login)+";f.elements.password.value="+JSON.stringify(account.password)+";f.requestSubmit();return true;})()");
  await login();
  await waitFor(()=>evaluate("document.querySelector('#workspace')?.hidden === false && document.querySelectorAll('#tracks .song').length===2"));
  assert.deepEqual(await evaluate("[...document.querySelectorAll('#tracks .song')].map(e=>e.textContent)"),["Amber","Zenith"]);
  await evaluate("(()=>{const s=document.querySelector('#library-sort');s.value='oldest';s.dispatchEvent(new Event('change'));return true;})()");
  await waitFor(()=>evaluate("document.querySelector('#tracks .song')?.textContent==='Zenith'"));
  await waitFor(()=>evaluate("!busy && document.querySelector('#tracks select')?.options.length===2"));
  assert.match(await evaluate("document.querySelector('#tracks tr').textContent"),/Nightfall · 3:02/);
  await evaluate("(()=>{ const sel=document.querySelector('#tracks select');sel.selectedIndex=1;sel.dispatchEvent(new Event('change'));return true; })()");
  assert.match(await evaluate("document.querySelector('#tracks .like-origin').textContent"),/Яндекс/);
  await click("#tracks .like");
  await waitFor(()=>evaluate("!busy && library.tracks.length===1"));
  await click("#filter-own");
  await waitFor(()=>evaluate("document.querySelectorAll('#tracks .song').length===1"));
  await click("#tracks .like");
  await waitFor(()=>evaluate("!busy && library.tracks.length===0"));
  await click('[data-service="all"]');
  assert.equal(await evaluate("document.querySelector('#tracks select').options.length"),2);
  await click("#tracks .more-actions"); await click("#visibility");
  await waitFor(()=>evaluate("!busy && document.querySelectorAll('#tracks .song').length===1"));
  await click("#filter-hidden");
  assert.equal(await evaluate("document.querySelector('#tracks .song').textContent"),"Zenith");
  await click("#tracks .more-actions"); await click("#visibility");
  await waitFor(()=>evaluate("!busy && document.querySelectorAll('#tracks .song').length===0"));
  await click('[data-service="all"]');
  assert.equal(await evaluate("document.querySelectorAll('#tracks .song').length"),2);
  await waitFor(()=>evaluate("queueOwner?.ready"));
  if (process.argv.includes("--measure")) {
    const {measureLibrary}=await import("./measure-library.mjs");
    for(const size of [100,1000,10000,50000]) {
      const result=await evaluate("("+measureLibrary.toString()+")("+size+")");
      console.log("Library metrics", JSON.stringify(result));
      assert.ok(result.visibleRows<=100);
      assert.equal(result.queueRows,Math.min(size,100));
      assert.ok(result.loadedCovers>=result.visibleCovers && result.loadedCovers<100);
      if(size>100) assert.equal(result.nextPage,"101–200 из "+size);
    }
  }
  await capture("library");
  if (process.argv.includes("--offline")) {
    const stopped = once(backend,"exit");
    backend.kill();
    await stopped;
    await waitFor(()=>evaluate("!busy"));
    await evaluate("refresh(true)");
    assert.equal(await evaluate("document.querySelector('#sync-state').hasAttribute('data-offline')"),true);
    assert.equal(await evaluate("document.querySelectorAll('#tracks .song').length"),2);
    await capture("offline");
    if (process.argv.includes("--restart")) {
      await click("#tracks .like");
      await waitFor(()=>evaluate("!busy && library.pending===1 && library.tracks.length===1"));
      await restartClient();
      await waitFor(()=>evaluate("!busy && library?.offline && library.pending===1 && queueOwner?.ready"));
      assert.equal(await evaluate("library.tracks.length"),1);
    }
    backend = startServer();
    await waitFor(async () => (await fetch(origin+"/health")).status===204);
    await evaluate("refresh(true)");
    assert.equal(await evaluate("document.querySelector('#sync-state').hasAttribute('data-offline')"),false);
    if (process.argv.includes("--restart")) {
      const confirmed=await (await fetch(origin+"/v2/likes",{headers:{authorization:"Bearer "+token}})).json();
      assert.equal(confirmed.entries.filter(row=>row.own).length,1);
      assert.equal(await evaluate("library.pending"),0);
      await click("#tracks .like");
      await waitFor(()=>evaluate("!busy && library.pending===0 && library.tracks.length===0"));
      console.log("Offline like restored after restart and confirmed by server");
    }
    console.log("Offline cache and recovery verified");
  }
  if (process.argv.includes("--layout")) {
    assert.equal(await evaluate("document.querySelector('#local-player').hidden"),false);
    await evaluate("document.dispatchEvent(new KeyboardEvent('keydown',{code:'KeyK',ctrlKey:true,bubbles:true}))");
    assert.equal(await evaluate("document.activeElement.id"),"search");
    await evaluate("document.querySelector('#search').blur()");
    for(const [width,height] of [[1440,900],[800,600],[360,480]]){
      await cdp("Emulation.setDeviceMetricsOverride",{width,height,deviceScaleFactor:1,mobile:false});
      await evaluate("document.querySelector('#tracks .song').textContent='Очень длинное название записи '.repeat(30)");
      assert.equal(await evaluate("document.documentElement.scrollWidth <= innerWidth && document.querySelector('#workspace').scrollWidth <= innerWidth"),true);
      assert.equal(await evaluate("document.querySelector('#local-player').getBoundingClientRect().bottom<=innerHeight+1"),true);
      if(width<=880) assert.equal(await evaluate("document.querySelector('#open-queue').getBoundingClientRect().bottom <= document.querySelector('.topbar').getBoundingClientRect().top"),true);
      await capture("layout-"+width);
    }
    await cdp("Emulation.clearDeviceMetricsOverride");
    await evaluate("render()");
  }
  await click("#tracks .enqueue");
  await click("#tracks tr:nth-child(2) .more-actions"); await click("#insert-next");
  await click("#open-queue");
  assert.equal(await evaluate("document.querySelectorAll('#queue-list li').length"),2);
  assert.match(await evaluate("document.querySelector('#queue-list li').textContent"),/Amber/);
  await capture("queue");
  await click("#queue-list li button:nth-child(3)");
  assert.match(await evaluate("document.querySelector('#queue-list li').textContent"),/Zenith/);
  await click("#queue-list li button:last-child");
  assert.equal(await evaluate("document.querySelectorAll('#queue-list li').length"),1);
  await evaluate("document.querySelector('#queue-dialog').close()");
  const remote=await (await fetch(origin+"/v2/likes",{headers:{authorization:"Bearer "+token}})).json();
  assert.equal(remote.entries.length,3);
  assert.ok(remote.entries.every(row=>row.imported && !row.own));
  await evaluate("document.querySelector('#open-settings').click()");
  await capture("settings");
  await evaluate("document.querySelector('#open-connections').click()");
  await waitFor(()=>evaluate("document.querySelector('#spotify-status')?.textContent?.includes('Client ID')"));
  assert.equal(await evaluate("document.querySelector('#spotify-connect').hidden"),true);
  await waitFor(()=>evaluate("document.querySelector('#yandex-status')?.textContent?.includes('Client ID')"));
  assert.equal(await evaluate("document.querySelector('#yandex-connect').hidden"),true);
  await waitFor(()=>evaluate("document.querySelector('#youtube-status')?.textContent?.includes('Google')"));
  assert.equal(await evaluate("document.querySelector('#youtube-connect').hidden"),true);
  await capture("connections");
  await cdp("Emulation.setDeviceMetricsOverride",{width:375,height:720,deviceScaleFactor:1,mobile:false});
  assert.equal(await evaluate("document.documentElement.scrollWidth <= innerWidth"),true);
  await evaluate("document.querySelector('#connections-dialog').close()");
  await capture("narrow");
  assert.equal(await evaluate("embeddedProviders.has('youtube')"),true);
  await click("#open-settings");
  await click("#signout");
  await waitFor(()=>evaluate("!busy && document.querySelector('#signin')?.hidden === false"));
  assert.equal(await evaluate("queue.order.length"),0);
  await login();
  await waitFor(()=>evaluate("!busy && queueOwner?.ready && queue.order.length === 1"));
  assert.equal(await evaluate("queue.current"),null);
  assert.equal(await evaluate("queue.order[0].sources[0].title"),"Amber");
  if (process.argv.includes("--restart")) {
    await restartClient();
    await cdp("Emulation.setDeviceMetricsOverride",{width:375,height:720,deviceScaleFactor:1,mobile:false});
    await waitFor(()=>evaluate("!busy && !guestMode && !document.querySelector('#workspace').hidden && queueOwner?.ready && queue.order.length===1"));
    assert.equal(await evaluate("queue.order[0].sources[0].title"),"Amber");
    console.log("Session and queue restored after process restart");
  }
  if (process.argv.includes("--flow")) {
    await click("#start-flow");
    await waitFor(()=>evaluate("!flow && document.querySelector('#library-message').textContent.includes('Нет доступных рекомендаций')"));
    assert.equal(await evaluate("queue.order.length"),1);
    assert.equal(await evaluate("queue.order[0].sources[0].title"),"Amber");
    await click("#listen-liked");
    await waitFor(()=>evaluate("queue.order.length===2 && !queue.active"));
    assert.equal(await evaluate("queue.repeat"),"off");
    assert.equal(await evaluate("flow"),null);
    console.log("Independent queue and empty flow verified");
  }
  let playFixture;
  if (process.argv.includes("--mixed") || process.argv.includes("--soak") || process.argv.includes("--wav")) {
    // Pretend the native file chooser registered a silent PCM fixture.
    // These paths only exist inside this run's isolated temporary directory.
    const {DatabaseSync} = await import("node:sqlite");
    const file=path.join(dir,"silence.wav");
    const id="a".repeat(32);
    const wav=Buffer.alloc(44+44100*2*2*3);
    wav.write("RIFF"); wav.writeUInt32LE(wav.length-8,4);
    wav.write("WAVEfmt ",8); wav.writeUInt32LE(16,16);
    wav.writeUInt16LE(1,20); wav.writeUInt16LE(2,22);
    wav.writeUInt32LE(44100,24); wav.writeUInt32LE(176400,28);
    wav.writeUInt16LE(4,32); wav.writeUInt16LE(16,34);
    wav.write("data",36); wav.writeUInt32LE(wav.length-44,40);
    await fs.writeFile(file,wav);
    const db = new DatabaseSync(path.join(dir,"guest.playback.sqlite3"),{open:true});
    try {
      db.prepare("INSERT INTO queue_files(scope,id,path) VALUES(?,?,?)").run(origin+"/\n"+account.login,id,file);
    } finally { db.close(); }
    const audio = {service:"local",track_id:id,title:"silence.wav"};
    playFixture=async()=>{
      await evaluate("(()=>{queue.clear();queue.add(["+JSON.stringify(audio)+"]);startEntry(queue.order[0]);return true;})()");
      await waitFor(()=>evaluate("localPlayback?.source==='local' && localPlayback.state==='playing' && localPlayback.position>0"));
      await waitFor(()=>evaluate("localPlayback?.state==='finished'"));
      console.log("Local WAV playback verified");
    };
    if (process.argv.includes("--wav")) await playFixture();
    if (process.argv.includes("--soak")) {
      const {measurePlayback}=await import("./measure-playback.mjs");
      await measurePlayback(gui.pid,evaluate,audio);
    }
    if (process.argv.includes("--mixed")) {
      const video = {service:"youtube",track_id:"jNQXAC9IVRw",title:"Public video"};
      await evaluate("(()=>{queue.clear();for(const t of "+JSON.stringify([audio,video,audio])+")queue.add([t]);startEntry(queue.order[0]);return true;})()");
      for(const [index,service] of [[0,"local"],[1,"youtube"],[2,"local"]]){
        await waitFor(()=>evaluate("queue.index === "+index+" && localPlayback?.source === '"+service+"' && localPlayback.state === 'playing' && localPlayback.position > 0"),45000);
        console.log("Playback confirmed",index,service);
        assert.equal(await evaluate("document.querySelector('#open-queue').getBoundingClientRect().bottom <= document.querySelector('.topbar').getBoundingClientRect().top"),true);
        assert.equal(await evaluate("document.querySelector('#library-message').textContent"),"");
        await capture("playing-"+index);
        if (index===0 && process.argv.includes("--media")) {
          assert.equal(await evaluate("nativeMedia"),true,"SMTC subscription unavailable");
          await waitFor(()=>evaluate("mediaPublished && JSON.parse(mediaSignature).status==='playing'"),1500);
          await evaluate("mediaAction('pause')");
          await waitFor(()=>evaluate("localPlayback?.state === 'paused' && mediaPublished"));
          await evaluate("mediaAction('play')");
          await waitFor(()=>evaluate("localPlayback?.state === 'playing' && mediaPublished"));
          console.log("SMTC registered, UI transport pause and resume confirmed");
        }
      }
      await waitFor(()=>evaluate("localPlayback?.state === 'finished'"));
      assert.equal(await evaluate("youtube.active"),false);
      await click("#local-close");
    }
  }
  if (verifyVideo) {
    await cdp("Network.enable");
    ws.addEventListener("message",e=>{
      const {method,params}=JSON.parse(e.data);
      if(method==="Network.loadingFailed") console.log("Resource",params.type,params.errorText);
      if(method==="Network.responseReceived" && ["Document","Script"].includes(params.type))
        console.log(params.type,new URL(params.response.url).origin,params.response.status);
    });
    const video = process.argv.includes("--to-end") ? "jNQXAC9IVRw" : "M7lc1UVf-VE";
    await evaluate("playProvider({track_id:"+JSON.stringify(video)+",title:'YouTube Player API'},'youtube')");
    await waitFor(()=>evaluate("document.querySelector('#youtube-frame iframe')?.clientHeight >= 200"));
    await waitFor(()=>evaluate("document.querySelector('#youtube-frame iframe')?.contentDocument === null"));
    console.log("Frame loaded under",await evaluate("location.origin"));
    const result = await waitFor(()=>evaluate("localPlayback?.state === 'playing' && localPlayback?.position > 1 ? 'playing' : document.querySelector('#local-message').textContent || null"),30000);
    console.log("YouTube result",result);
    if(result === "playing"){
      await evaluate("document.querySelector('#local-toggle').click()");
      await waitFor(()=>evaluate("localPlayback?.state === 'paused'"));
      const paused = await evaluate("localPlayback.position");
      console.log("Paused at",paused,"of",await evaluate("localPlayback.duration"));
      await evaluate("document.querySelector('#local-toggle').click()");
      await waitFor(()=>evaluate("localPlayback?.state === 'playing' && localPlayback.position > "+(paused+1)));
      if (process.argv.includes("--to-end")) {
        await waitFor(()=>evaluate("localPlayback?.finished && localPlayback.state === 'finished'"),180000);
        console.log("Finished at",await evaluate("localPlayback.position"));
      }
      await evaluate("document.querySelector('#local-close').click()");
      assert.equal(await evaluate("youtube.active"),false);
    }
    assert.equal(result,"playing");
  }
  await evaluate("document.querySelector('#open-settings').click()");
  await evaluate("document.querySelector('#signout').click()");
  await waitFor(()=>evaluate("document.querySelector('#signin')?.hidden === false"));
  assert.equal(await evaluate("document.querySelector('#queue-size').textContent"),"0");
  console.log("OK WebView2: sign-in, grouped imports, source selection, likes, hiding, queue editing and restore, sorting, three provider settings, narrow viewport, sign-out");
  if (process.argv.includes("--guest")) {
    await click("#continue-guest");
    await waitFor(()=>evaluate("document.querySelector('#guest-notice').open"));
    await click("#accept-guest");
    await waitFor(()=>evaluate("guestMode && !busy && !document.querySelector('#workspace').hidden && queueOwner?.ready"));
    assert.equal(await evaluate("library.tracks.length"),0);
    assert.equal(await evaluate("queue.order.length"),0);
    console.log("Guest library and queue isolated");
    if (process.argv.includes("--wav")) {
      const {DatabaseSync}=await import("node:sqlite");
      const db=new DatabaseSync(path.join(dir,"guest.playback.sqlite3"));
      try {
        db.prepare("INSERT INTO queue_files(scope,id,path) VALUES(?,?,?)").run("guest","a".repeat(32),path.join(dir,"silence.wav"));
      } finally { db.close(); }
      await playFixture();
      await evaluate("flushQueue()");
      await restartClient();
      await waitFor(()=>evaluate("!busy && guestMode && queueOwner?.ready"));
      assert.equal(await evaluate("queue.order[0].sources[0].title"),"silence.wav");
      assert.equal(await evaluate("!!localPlayback?.title"),false);
      console.log("Guest queue restored without autoplay");
    }
  }
} finally {
  ws?.close();
  gui?.kill();
  backend.kill();
  console.log("Fixture files:",dir);
}
