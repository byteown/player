import {test} from "node:test";
import assert from "node:assert/strict";
import {DatabaseSync} from "node:sqlite";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import {registerWav} from "./audio-fixture.mjs";

test("PCM fixtures register independent queue scopes with opaque IDs",async t=>{
  const dir=await fs.mkdtemp(path.join(os.tmpdir(),"player-wav-"));
  t.after(()=>fs.rm(dir,{recursive:true,force:true}));
  const db=new DatabaseSync(path.join(dir,"guest.playback.sqlite3"));
  try {
    db.exec("CREATE TABLE queue_files(scope TEXT,id TEXT,path TEXT,PRIMARY KEY(scope,id))");
    const account=await registerWav(dir,"account");
    const guest=await registerWav(dir,"guest");
    assert.deepEqual(guest,account);
    assert.match(guest.track_id,/^[a-f0-9]{32}$/);
    const rows=db.prepare("SELECT path FROM queue_files WHERE id=?").all(guest.track_id);
    assert.equal(rows.length,2);
    const pcm=await fs.readFile(rows[0].path);
    assert.equal(pcm.toString("ascii",0,4),"RIFF");
    assert.equal(pcm.readUInt32LE(40),pcm.length-44);
    assert.equal(pcm.readUInt32LE(40)/pcm.readUInt32LE(28),3);
    assert.ok(pcm.subarray(44).every(sample=>sample===0));
  } finally { db.close(); }
});
