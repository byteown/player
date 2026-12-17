"use strict";

let queueOwner = null;
let queuePosition = 0;
let queueVolume = 1;
let resumeEntry = null;
let resumePosition = 0;
let queueWrites = Promise.resolve();
let saveTimer;
let lastSaved = 0;
let lastCheckpoint = "";

function detachQueue() {
  clearTimeout(saveTimer);
  queueOwner = null;
  resumeEntry = null;
  resumePosition = queuePosition = 0;
  queueVolume = 1;
  lastCheckpoint = "";
}

async function restoreQueue(login) {
  const owner = queueOwner = {login, ready:false};
  try {
    await queueWrites;
    const saved = await invoke("load_queue",{login});
    if (owner !== queueOwner) return;
    if (saved && !queue.items.length) {
      queue.restore(saved);
      if (typeof syncDeckModes === "function") syncDeckModes();
      resumeEntry = queue.current;
      resumePosition = queuePosition = saved.position;
      queueVolume = saved.volume;
      if (!localPlayback?.title && Number.isFinite(saved.volume)) {
        void controlPlayback("volume", { value: saved.volume });
      }
      drawQueue();
    }
    owner.ready = true;
    if (queue.items.length && !saved) scheduleQueueSave();
  } catch {
    if (owner === queueOwner) message("library-message","Не удалось восстановить очередь на устройстве.");
  }
}

function scheduleQueueSave() {
  if (!queueOwner?.ready) return;
  clearTimeout(saveTimer);
  saveTimer = setTimeout(flushQueue,200);
}

function flushQueue() {
  clearTimeout(saveTimer);
  const owner = queueOwner;
  if (!owner?.ready) return queueWrites;
  const state = queue.snapshot(queue.active ? queuePosition : 0, queueVolume);
  lastSaved = Date.now();
  queueWrites = queueWrites.then(() => invoke("save_queue",{login:owner.login,queue:state})).catch(()=>{
    if (owner === queueOwner) message("library-message","Не удалось сохранить очередь на устройстве.");
  });
  return queueWrites;
}

function checkpointQueue(urgent) {
  const mark = [queue.current?.key,queuePosition,queueVolume].join("/");
  if (mark === lastCheckpoint) return;
  if (urgent || Date.now() - lastSaved >= 5000) {
    lastCheckpoint = mark;
    scheduleQueueSave();
  }
}

document.addEventListener("visibilitychange",()=>{
  if (document.hidden && queueOwner?.ready) void flushQueue();
});
