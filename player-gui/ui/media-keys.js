"use strict";

let nativeMedia = false;
let mediaSignature = "";
let mediaPublished = false;
let publishingMedia = false;
let pendingMedia = null;
let mediaRetryAt = 0;

function mediaAction(action) {
  if (!localPlayback?.title || localPlayback.source === "youtube") return;
  if (action === "play" || action === "pause") {
    const expected = action === "play" ? "paused" : "playing";
    if (localPlayback.state === expected) void controlPlayback("toggle_pause");
    return;
  }
  if (action === "next" && $("local-next").disabled) return;
  if (action === "previous" && $("local-prev").disabled) return;
  if (["next","previous","close"].includes(action)) void controlPlayback(action);
}

function publishMedia(snapshot) {
  if (!nativeMedia) return;
  const external = !snapshot?.title || snapshot.source === "youtube";
  const update = {
    title:external ? "" : snapshot.title,
    status:external ? "idle" : snapshot.state,
    previous:!external && !$("local-prev").disabled,
    next:!external && !$("local-next").disabled
  };
  const signature = JSON.stringify(update);
  if (signature === mediaSignature && (!mediaRetryAt || Date.now() < mediaRetryAt)) return;
  mediaSignature = signature;
  mediaRetryAt = 0;
  pendingMedia = update;
  if (!publishingMedia) void flushMedia();
}

// Keep the last snapshot while the platform is registering or releasing controls.
async function flushMedia() {
  publishingMedia = true;
  while (pendingMedia) {
    const update = pendingMedia;
    pendingMedia = null;
    try {
      mediaPublished = await invoke("update_media",update);
    } catch { mediaPublished = false; }
    mediaRetryAt = !mediaPublished && ["playing","paused"].includes(update.status)
      ? Date.now() + 5000 : 0;
  }
  publishingMedia = false;
}

window.addEventListener("DOMContentLoaded", async () => {
  try {
    const events = new window.__TAURI__.core.Channel();
    events.onmessage = mediaAction;
    nativeMedia = await invoke("subscribe_media",{events});
    publishMedia(localPlayback);
  } catch { nativeMedia = false; }
});

window.addEventListener("keydown",event=>{
  if (event.repeat || event.defaultPrevented || (nativeMedia && mediaPublished)) return;
  const keys = {MediaTrackNext:"next", MediaTrackPrevious:"previous", MediaStop:"close",
    MediaPlay:"play", MediaPause:"pause",
    MediaPlayPause:localPlayback?.state === "paused" ? "play" : "pause"};
  if (Object.hasOwn(keys,event.key) && localPlayback?.title && localPlayback.source !== "youtube") {
    event.preventDefault();
    mediaAction(keys[event.key]);
  }
});
