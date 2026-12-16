// Run on a disposable Linux desktop with WebKitWebDriver and playerctl.
import assert from "node:assert/strict";
import {spawn,execFile} from "node:child_process";
import {once} from "node:events";
import fs from "node:fs/promises";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import {setTimeout as delay} from "node:timers/promises";
import {promisify} from "node:util";
import {registerWav,writeWav} from "./audio-fixture.mjs";
import {measureLibrary} from "./measure-library.mjs";

if (process.platform!=="linux") throw Error("Run this smoke test on Linux");
const background=process.argv.includes("--background");
const chooser=process.argv.includes("--chooser") || background;
const nullOutput=process.argv.includes("--null-output");
// Start the bus itself with disposable data and config directories.
if(!process.argv.includes("--private-bus")) {
  const dir=await fs.mkdtemp(path.join(os.tmpdir(),"player-webkit-"));
  const env={...process.env,XAUTHORITY:process.env.XAUTHORITY??path.join(os.homedir(),".Xauthority"),
    HOME:dir,XDG_DATA_HOME:path.join(dir,"data"),
    XDG_CONFIG_HOME:path.join(dir,"config"),XDG_CACHE_HOME:path.join(dir,"cache"),
    TAURI_WEBVIEW_AUTOMATION:"true",PLAYER_GUI_SERVER_URL:"http://127.0.0.1:1",
    PLAYER_GUI_GUEST_DB:path.join(dir,"guest.sqlite3"),
    PLAYER_GUI_ACCOUNT_DB:path.join(dir,"account.sqlite3"),
    PLAYER_GUI_SESSION_NAMESPACE:path.basename(dir)};
  for(const key of Object.keys(env)) {
    if(/^PLAYER_(SPOTIFY|YOUTUBE|YANDEX)_/.test(key)) delete env[key];
  }
  try {
    if(nullOutput) {
      // Keep the test daemon, socket and authentication cookie in the same profile.
      for(const key of Object.keys(env)) if(key.startsWith("PULSE_")) delete env[key];
      env.XDG_RUNTIME_DIR=path.join(dir,"runtime");
      await fs.mkdir(env.XDG_RUNTIME_DIR,{mode:0o700});
      env.PULSE_COOKIE=path.join(env.XDG_CONFIG_HOME,"pulse/cookie");
    }
    const command=["dbus-run-session","--",process.execPath,import.meta.filename,
      "--private-bus",...process.argv.slice(2)];
    // Keyboard automation must stay inside our private X server.
    if(chooser) {
      delete env.WAYLAND_DISPLAY;
      env.GDK_BACKEND="x11";
      command.unshift("xvfb-run","-a","-s","-screen 0 1280x900x24");
    }
    const child=spawn(command[0],command.slice(1),{env,stdio:"inherit"});
    const [code]=await once(child,"exit");
    process.exitCode=code??1;
  } finally {
    await fs.rm(dir,{recursive:true,force:true});
  }
  process.exit();
}
const dir=process.env.HOME;
assert.ok(path.basename(dir).startsWith("player-webkit-") &&
  process.env.PLAYER_GUI_GUEST_DB===path.join(dir,"guest.sqlite3"));
const run=promisify(execFile);
const application=path.resolve(process.argv.find(arg=>arg.startsWith("--gui="))?.slice(6)
  ?? "target/"+(process.argv.includes("--release")?"release":"debug")+"/player-gui");
await fs.access(application,fs.constants.X_OK);
async function freePort() {
  const socket=net.createServer().listen(0,"127.0.0.1");
  await once(socket,"listening");
  const {port}=socket.address();
  await new Promise(resolve=>socket.close(resolve));
  return port;
}

const account=process.argv.includes("--account") || process.argv.includes("--layout");
const server=path.resolve("target/debug/player-server");
let backend;
if(account) {
  await fs.access(server,fs.constants.X_OK);
  delete process.env.GNOME_KEYRING_CONTROL;
  process.env.PLAYER_GUI_SERVER_URL="http://127.0.0.1:"+await freePort();
  const keyring=spawn("gnome-keyring-daemon",["--unlock","--components=secrets",
    "--control-directory",path.join(dir,"keyring")],{stdio:["pipe","ignore","ignore"]});
  keyring.stdin.end(crypto.randomUUID());
  assert.equal((await once(keyring,"exit"))[0],0);
}
const origin=process.env.PLAYER_GUI_SERVER_URL;
async function startServer() {
  backend=spawn(server,["serve"],{stdio:"ignore",env:{...process.env,
    PLAYER_SERVER_ADDR:new URL(origin).host,PLAYER_SERVER_DB:path.join(dir,"server.sqlite3")}});
  await waitFor("server",async()=>backend.exitCode===null &&
    await fetch(origin+"/health").then(r=>r.status===204,()=>false));
}
async function stopServer() {
  if(backend && backend.exitCode===null) {
    const ended=once(backend,"exit");
    backend.kill();
    await ended;
  }
}
const port=await freePort();
const driver=spawn("WebKitWebDriver",["--host=127.0.0.1","--port="+port],{stdio:"ignore",detached:true});
const closed=once(driver,"close").catch(()=>{});
let session;
async function request(method,route,body) {
  const response=await fetch("http://127.0.0.1:"+port+route,{
    method,headers:{"content-type":"application/json"},signal:AbortSignal.timeout(60000),
    body:JSON.stringify(body)
  });
  const {value}=await response.json();
  if(!response.ok) throw Error("WebDriver "+route+" failed: "+value?.error);
  return value;
}
async function waitFor(label,check) {
  for(let i=0;i<200;i++) {
    if(driver.exitCode!==null || !driver.pid) throw Error("WebKitWebDriver unavailable");
    if(await check()) return;
    await delay(100);
  }
  throw Error("Timed out: "+label);
}
const evaluate=(script,...args)=>request("POST",session+"/execute/sync",{script,args});
async function launch() {
  const {sessionId}=await request("POST","/session",{capabilities:{alwaysMatch:{
    "webkitgtk:browserOptions":{binary:application,args:[]}
  }}});
  assert.ok(sessionId);
  session="/session/"+encodeURIComponent(sessionId);
  await request("POST",session+"/timeouts",{script:55000});
}
async function close() {
  if(session) await request("DELETE",session);
  session=null;
}
const ready=()=>waitFor("guest queue",()=>evaluate("return typeof queueOwner!=='undefined' && guestMode && !busy && queueOwner?.ready"));
async function openWav() {
  if(!chooser) {
    const track=await registerWav(dir,"guest");
    await evaluate("queue.add([arguments[0]]); startEntry(queue.order[0]);",track);
    return track;
  }
  assert.ok(process.env.XAUTHORITY?.includes("/xvfb-run."));
  const file=await writeWav(dir);
  await evaluate('document.querySelector(".open-audio").click()');
  const xdo=(...args)=>run("xdotool",args,{timeout:10000});
  const found=await xdo("search","--sync","--onlyvisible","--name","^Открыть аудиофайлы$");
  const window=found.stdout.trim();
  assert.match(window,/^\d+$/);
  await xdo("windowfocus","--sync",window);
  await xdo("key","ctrl+l");
  await xdo("type","--delay","8",file);
  await delay(350);
  await xdo("key","Return");
  await waitFor("file selection",()=>evaluate("return !choosingAudio && queue.order.length===1"));
  const track=await evaluate("return queue.order[0].sources[0]");
  assert.equal(track.title,path.basename(file));
  assert.match(track.track_id,/^[a-f0-9]{32}$/);
  console.log("File chooser OK");
  return track;
}

async function checkLayout() {
  const rect=await request("GET",session+"/window/rect");
  await evaluate(`
    $("search").blur();
    document.dispatchEvent(new KeyboardEvent("keydown",{code:"KeyK",ctrlKey:true,bubbles:true}));
  `);
  assert.equal(await evaluate("return document.activeElement.id"),"search");
  for(const [width,height] of [[800,600],[360,480]]) {
    await request("POST",session+"/window/rect",{width,height});
    await waitFor("window resize",()=>evaluate("return innerWidth===arguments[0] && innerHeight===arguments[1]",width,height));
    const fits=await evaluate(`
      document.querySelector("#tracks .song").textContent="Очень длинное название записи ".repeat(30);
      return document.documentElement.scrollWidth<=innerWidth &&
        $("workspace").scrollWidth<=innerWidth &&
        $("local-player").getBoundingClientRect().bottom<=innerHeight+1 &&
        $("open-queue").getBoundingClientRect().bottom<=document.querySelector(".topbar").getBoundingClientRect().top;
    `);
    assert.ok(fits,"Overflow at "+width+"×"+height);
  }
  await request("POST",session+"/window/rect",rect);
  await evaluate("render()");
  console.log("Search shortcut and compact layout OK");
}

async function checkAccount() {
  const login="linux-fixture";
  const password=crypto.randomUUID();
  await evaluate(`
    $("toggle-auth").click();
    const fields=signinForm.elements;
    fields.login.value=arguments[0];
    fields.password.value=fields.confirmation.value=arguments[1];
    signinForm.requestSubmit();`,login,password);
  await waitFor("registration",()=>evaluate("return !busy && queueOwner?.ready && !guestMode"));
  assert.equal(await evaluate("return queueOwner.login"),login);
  await stopServer();
  await evaluate(`
    $("show-add").click();
    addForm.elements.link.value="https://youtu.be/00000000001";
    addForm.elements.title.value="Offline";
    addForm.requestSubmit();`);
  await waitFor("pending like",()=>evaluate("return !busy && library.pending===1 && library.tracks.length===1"));
  await close();
  await launch();
  await waitFor("offline restart",()=>evaluate("return typeof library!=='undefined' && !busy && library?.offline && library.pending===1 && queueOwner?.ready"));
  await startServer();
  await evaluate("return refresh(true)");
  await waitFor("replay",()=>evaluate("return library.pending===0 && !library.offline"));
  const response=await fetch(origin+"/v1/session",{method:"POST",
    headers:{"content-type":"application/json"},body:JSON.stringify({login,password})});
  assert.equal(response.status,200);
  const {token}=await response.json();
  const likes=await fetch(origin+"/v2/likes",{headers:{authorization:"Bearer "+token}});
  assert.equal(likes.status,200);
  assert.equal((await likes.json()).entries.filter(row=>row.own).length,1);
  if(process.argv.includes("--layout")) await checkLayout();
  await evaluate('$("open-settings").click(); $("signout").click()');
  await waitFor("sign out",()=>evaluate('return !busy && !$("signin").hidden'));
  console.log("Registration, offline restart, replay and sign-out OK");
}

let pulse;
try {
  if(nullOutput) {
    pulse=spawn("pulseaudio",["-n","--daemonize=no","--exit-idle-time=-1",
      "--load=module-native-protocol-unix","--load=module-null-sink"],{stdio:"ignore"});
    const failed=once(pulse,"exit").catch(()=>{});
    const socket=path.join(process.env.XDG_RUNTIME_DIR,"pulse/native");
    for(let i=0;i<100 && !await fs.stat(socket).then(s=>s.isSocket(),()=>false);i++) {
      await Promise.race([delay(50),failed]);
      if(!pulse.pid || pulse.exitCode!==null) throw Error("Test PulseAudio exited");
    }
    await fs.access(socket);
  }
  if(account) await startServer();
  await waitFor("WebDriver",()=>request("GET","/status").then(v=>v.ready,()=>false));
  await launch();
  await waitFor("sign in",()=>evaluate("return document.querySelector('#signin')?.hidden===false && !busy"));
  if(account) await checkAccount();
  await evaluate("document.querySelector('#continue-guest').click()");
  await waitFor("guest notice",()=>evaluate("return document.querySelector('#guest-notice').open"));
  await evaluate("document.querySelector('#accept-guest').click()");
  await ready();
  assert.equal(await evaluate("return queue.order.length+library.tracks.length"),0);
  if(process.argv.includes("--measure")) {
    for(const size of [100,1000,10000,50000]) {
      const result=await evaluate("return ("+measureLibrary.toString()+")(arguments[0])",size);
      assert.equal(result.visibleRows,100);
      assert.equal(result.queueRows,100);
      assert.ok(result.loadedCovers>=result.visibleCovers && result.loadedCovers<100);
      if(size>100) assert.equal(result.nextPage,"101–200 из "+size);
      console.log("WebKitGTK",JSON.stringify(result));
    }
  }
  const track=await openWav();
  await waitFor("WAV and MPRIS",()=>evaluate("return localPlayback?.source==='local' && localPlayback.state==='playing' && localPlayback.position>0 && mediaPublished"));
  const {stdout}=await run("playerctl",["-l"]);
  const players=stdout.split(/\r?\n/).filter(name=>/^Player\.instance\d+$/.test(name));
  assert.equal(players.length,1,"Expected one Player on isolated D-Bus");
  if(nullOutput) {
    const {stdout}=await run("pactl",["-f","json","list","sink-inputs"]);
    const name="cpal-pulseaudio-"+players[0].split("instance")[1];
    assert.ok(JSON.parse(stdout).some(input=>input.properties["application.name"]===name),
      "Expected direct CPAL PulseAudio output");
    console.log("CPAL PulseAudio output OK");
  }
  const control=command=>run("playerctl",["-p",players[0],command],{timeout:5000});
  assert.ok((await control("metadata")).stdout.includes(track.title));
  await control("pause");
  await waitFor("pause",()=>evaluate("return localPlayback?.state==='paused' && mediaPublished"));
  await waitFor("MPRIS pause",async()=> (await control("status")).stdout.trim()==="Paused");
  let mainWindow;
  if(background) {
    await evaluate("queue.add([arguments[0]]); drawQueue()",track);
    const found=await run("xdotool",["search","--onlyvisible","--name","^Player$"]);
    mainWindow=found.stdout.trim();
    assert.match(mainWindow,/^\d+$/);
    await run("xdotool",["windowunmap",mainWindow]);
    await waitFor("hidden WebView",()=>evaluate("return document.hidden"));
  }
  await control("play");
  await waitFor("resume",()=>evaluate("return localPlayback?.state==='playing'"));
  if(background) {
    await waitFor("background advance",()=>evaluate("return document.hidden && queue.index===1 && localPlayback?.state==='playing'"));
    await run("xdotool",["windowmap",mainWindow]);
    await waitFor("visible WebView",()=>evaluate("return !document.hidden"));
    console.log("Background transition OK");
  }
  await waitFor("natural end",()=>evaluate("return localPlayback?.state==='finished' && !mediaPublished"));
  if(process.argv.includes("--soak")) {
    const {measurePlayback}=await import("./measure-playback.mjs");
    await evaluate("return controlPlayback('close')");
    const pid=Number(players[0].split("instance")[1]);
    await measurePlayback(pid,expression=>evaluate("return "+expression),track);
    await evaluate("queue.clear(); queue.add([arguments[0]]); drawQueue()",track);
  }
  await evaluate("return flushQueue()");
  await close();
  await launch();
  await ready();
  assert.equal(await evaluate("return queue.order[0]?.sources[0]?.title"),track.title);
  assert.equal(await evaluate("return !!localPlayback?.title"),false);
  console.log("Guest WAV, MPRIS and restart OK");
} finally {
  try { await close(); } finally {
    if(driver.pid && driver.exitCode===null) {
      try { process.kill(-driver.pid,"SIGTERM"); } catch(error) { if(error.code!=="ESRCH") throw error; }
    }
    await closed;
    await stopServer();
    if(pulse?.pid && pulse.exitCode===null && !pulse.signalCode) {
      const stopped=once(pulse,"exit");
      pulse.kill();
      await stopped;
    }
  }
}
