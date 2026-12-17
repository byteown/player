// Run from the workspace root. Only a disposable SQLite database is opened.
import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {once} from "node:events";
import fs from "node:fs/promises";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import {setTimeout as delay} from "node:timers/promises";
import {randomUUID} from "node:crypto";

const dir=await fs.mkdtemp(path.join(os.tmpdir(),"player-sync-test-"));
const db=path.join(dir,"fixture.sqlite3");
const socket=net.createServer().listen(0,"127.0.0.1");
await once(socket,"listening");
const addr="127.0.0.1:"+socket.address().port;
await new Promise(resolve=>socket.close(resolve));
const profile=process.argv.includes("--release")?"release":"debug";
const executable=path.resolve("target",profile,"player-server"+(process.platform==="win32"?".exe":""));
await fs.access(executable);
const server=spawn(executable,["serve"],{
  env:{...process.env,PLAYER_SERVER_DB:db,PLAYER_SERVER_ADDR:addr},
  windowsHide:true,stdio:"ignore"
});
const origin="http://"+addr;
try {
  for(let i=0;i<100 && server.exitCode===null;i++){
    if(await fetch(origin+"/health").then(r=>r.status===204,()=>false)) break;
    await delay(100);
  }
  assert.equal(server.exitCode,null);
  await fs.access(db);
  const headers={"content-type":"application/json"};
  const account=await fetch(origin+"/v1/accounts",{method:"POST",headers,
    body:JSON.stringify({login:"benchmark",password:randomUUID()})});
  assert.equal(account.status,201);
  headers.authorization="Bearer "+(await account.json()).token;
  let revision=0;
  const ms=start=>+(performance.now()-start).toFixed(2);
  for(const size of [100,1000,10000,50000]){
    const body=JSON.stringify({base_revision:revision,
      connection:{service:"yandex_music",account_id:"fixture",display_name:"Sample"},
      tracks:Array.from({length:size},(_,i)=>({
        source:{kind:"remote",service:"yandex_music",track_id:String(i).padStart(11,"0")},
        metadata:{title:"Трек "+i,artists:["Группа "+i%71],album:"Альбом "+i%10,duration_ms:180000}
      }))
    });
    let start=performance.now();
    const imported=await fetch(origin+"/v2/imports",{method:"PUT",headers,body});
    assert.equal(imported.status,200);
    assert.equal((await imported.json()).revision,++revision);
    const importMs=ms(start);
    start=performance.now();
    const response=await fetch(origin+"/v2/sync",{headers});
    assert.equal(response.status,200);
    const data=await response.arrayBuffer();
    const fullMs=ms(start);
    assert.equal(JSON.parse(Buffer.from(data).toString()).imported.length,size);
    const timings=[];
    for(let i=0;i<11;i++){
      start=performance.now();
      const poll=await fetch(origin+"/v2/sync",{headers:{...headers,"x-player-revision":String(revision)}});
      assert.equal(poll.status,204);
      assert.equal((await poll.arrayBuffer()).byteLength,0);
      timings.push(ms(start));
    }
    console.log(JSON.stringify({profile,size,importMs,fullMs,bytes:data.byteLength,
      unchangedMedianMs:timings.sort((a,b)=>a-b)[5]}));
  }
} finally {
  if(server.exitCode===null){
    const ended=once(server,"exit");
    server.kill();
    await ended;
  }
  for(const suffix of ["","-wal","-shm","-journal"]) await fs.rm(db+suffix,{force:true});
  await fs.rmdir(dir);
}
