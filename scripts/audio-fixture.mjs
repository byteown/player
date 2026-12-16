import fs from "node:fs/promises";
import path from "node:path";

export async function writeWav(dir) {
  const file=path.join(dir,"silence.wav");
  const wav=Buffer.alloc(44+44100*2*2*3);
  wav.write("RIFF"); wav.writeUInt32LE(wav.length-8,4);
  wav.write("WAVEfmt ",8); wav.writeUInt32LE(16,16);
  wav.writeUInt16LE(1,20); wav.writeUInt16LE(2,22);
  wav.writeUInt32LE(44100,24); wav.writeUInt32LE(176400,28);
  wav.writeUInt16LE(4,32); wav.writeUInt16LE(16,34);
  wav.write("data",36); wav.writeUInt32LE(wav.length-44,40);
  await fs.writeFile(file,wav);
  return file;
}

// Register silent stereo PCM in a disposable queue in place of the file chooser.
export async function registerWav(dir,scope) {
  const {DatabaseSync}=await import("node:sqlite");
  const file=await writeWav(dir);
  const id="a".repeat(32);
  const db=new DatabaseSync(path.join(dir,"guest.playback.sqlite3"));
  try {
    db.prepare("INSERT INTO queue_files(scope,id,path) VALUES(?,?,?)").run(scope,id,file);
  } finally { db.close(); }
  return {service:"local",track_id:id,title:path.basename(file)};
}
