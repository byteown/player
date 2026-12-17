"use strict";

const glyphs = {
  heart:"M12 21C9 18 2 14 2 8.5A5.5 5.5 0 0 1 12 5.4 5.5 5.5 0 0 1 22 8.5C22 14 15 18 12 21Z",
  queue:"M3 5H21M3 11H15M3 17H12M18 14V22M14 18H22",
  file:"M3 19V5A1 1 0 0 1 4 4H9L12 7H20A1 1 0 0 1 21 8V19A1 1 0 0 1 20 20H4A1 1 0 0 1 3 19Z",
  plug:"M14 8l-1-1a4 4 0 0 0-6 0L4 10a4 4 0 0 0 0 6l1 1M10 16l1 1a4 4 0 0 0 6 0l3-3a4 4 0 0 0 0-6l-1-1M8 16l8-8",
  play:"M6 4L20 12 6 20Z",
  pause:"M7 5H10V19H7ZM14 5H17V19H14Z",
  close:"M6 6L18 18M18 6L6 18",
  wave:"M3 9V15M7.5 6V18M12 2V22M16.5 7V17M21 10V14",
  prev:"M5 5V19M19 5L8 12 19 19Z",
  next:"M19 5V19M5 5L16 12 5 19Z",
  add:"M12 4V20M4 12H20",
  menu:"M5 12h.2M12 12h.2M19 12h.2",
  volume:"M3 9H7L12 5V19L7 15H3ZM16 8Q20 12 16 16M19 5Q25 12 19 19",
  mute:"M3 9H7L12 5V19L7 15H3ZM16 9L22 15M22 9L16 15",
  refresh:"M20 6V11H15M4 18V13H9M20 11A8 8 0 0 0 5 8M4 13A8 8 0 0 0 19 16",
  shuffle:"M16 3h5v5M4 20L21 3M21 16v5h-5M15 15l6 6M4 4l5 5",
  repeat:"M17 1l4 4-4 4M3 11V9a4 4 0 0 1 4-4h14M7 23l-4-4 4-4M21 13v2a4 4 0 0 1-4 4H3"
};
function icon(name) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns,"svg");
  svg.setAttribute("viewBox","0 0 24 24");
  svg.setAttribute("aria-hidden","true");
  svg.setAttribute("class","glyph glyph-"+name);
  const path = document.createElementNS(ns,"path");
  path.setAttribute("d",glyphs[name]);
  svg.append(path);
  return svg;
}
function setButtonIcon(button, name) {
  if (!button) return;
  const current = button.querySelector(".glyph");
  if (button.dataset.icon === name && current) return;
  button.dataset.icon = name;
  const next = icon(name);
  if (current) current.replaceWith(next);
  else button.prepend(next);
}

function trackOptions(track, row) {
  const dialog = $("track-options");
  $("options-title").textContent = track.title;
  const visibility = $("visibility");
  visibility.hidden = guestMode || !row.sources.some(t=>t.imported);
  visibility.textContent = row.hidden ? "Вернуть в коллекцию" : "Скрыть на этом устройстве";
  visibility.onclick = ()=>{ dialog.close(); void toggleHidden(row); };
  const removeBtn = $("remove-track");
  if (removeBtn) {
    removeBtn.hidden = !(track.own && !track.imported);
    removeBtn.onclick = ()=>{
      dialog.close();
      void change("remove_track",{service:track.service,trackId:track.track_id},"library-message");
    };
  }
  $("insert-next").onclick = ()=>{ dialog.close(); enqueue(row,track,true); };
  dialog.showModal();
}

function playingTrack() {
  const selected = flow?.item?.track ?? queueRun?.source;
  if (!selected || !localPlayback?.title || selected.service !== localPlayback.source) return null;
  if (!library || selected.service === "local") return selected;
  return panelTracks.get(sourceKey(selected)) ?? selected;
}
let panelTracks = new Map();

function indexPanelTracks() {
  panelTracks = new Map();
  if (library) {
    for (const row of currentRows(library)) {
      for (const track of row.sources) panelTracks.set(sourceKey(track),track);
    }
  }
}

function syncRowPlayback(tr, activeKey) {
  if (!tr) return;
  if (activeKey === undefined) {
    const active = playingTrack();
    activeKey = active && !localPlayback?.finished ? sourceKey(active) : "";
  }
  const matches = Boolean(activeKey) && tr.dataset.sourceKey === activeKey;
  const playing = matches && !localPlayback?.paused && localPlayback?.state === "playing";
  const paused = matches && (localPlayback?.paused || localPlayback?.state === "loading" || localPlayback?.state === "buffering");
  tr.dataset.playback = playing ? "playing" : paused ? "paused" : "";
  const coverButton = tr.querySelector(".track-cover");
  const overlay = tr.querySelector(".cover-play");
  if (overlay) setButtonIcon(overlay, playing ? "pause" : "play");
  if (coverButton) {
    const verb = playing ? "Пауза"
      : tr.dataset.embedded === "true" ? "Воспроизвести" : "Открыть в сервисе";
    const text = verb + " «" + (tr.dataset.trackTitle || "") + "» · " + (tr.dataset.providerName || "");
    coverButton.title = text;
    coverButton.setAttribute("aria-label", text);
  }
}
function syncTrackRowsPlayback() {
  const tracks = $("tracks");
  if (!tracks?.children) return;
  const active = playingTrack();
  const activeKey = active && !localPlayback?.finished ? sourceKey(active) : "";
  for (const tr of tracks.children) syncRowPlayback(tr, activeKey);
}

let localArt;
function showPlayingCover(image, track) {
  if (track?.service !== "local") {
    if (localArt) delete image.dataset.cover;
    localArt = null;
    bindCover(image,track,false);
    return;
  }
  if (localArt === track) return;
  localArt = track;
  delete image.dataset.cover;
  bindCover(image,null,false);
  invoke("local_cover",{trackId:track.track_id,login:queueOwner?.login}).then(url=>{
    if (url && localArt === track) image.src = url;
  }).catch(()=>{});
}

function syncTransportModes() {
  const shuffleBtn = $("player-shuffle");
  const repeatBtn = $("player-repeat");
  if (!shuffleBtn || !repeatBtn) return;
  const disabled = Boolean(flow);
  shuffleBtn.disabled = disabled;
  repeatBtn.disabled = disabled;
  const shuffleOn = Boolean(queue.shuffle);
  shuffleBtn.setAttribute("aria-pressed", String(shuffleOn));
  const shuffleLabel = shuffleOn ? "Случайный порядок включён" : "Случайный порядок";
  shuffleBtn.title = shuffleLabel;
  shuffleBtn.setAttribute("aria-label", shuffleLabel);

  const repeatMode = queue.repeat || "off";
  repeatBtn.dataset.repeat = repeatMode;
  repeatBtn.setAttribute("aria-pressed", String(repeatMode !== "off"));
  const repeatLabel = { off: "Без повтора", all: "Повтор списка", one: "Повтор трека" }[repeatMode] || "Без повтора";
  repeatBtn.title = repeatLabel;
  repeatBtn.setAttribute("aria-label", repeatLabel);
}

function updatePanel() {
  const snapshot = localPlayback;
  if (snapshot?.title && Number.isFinite(snapshot.volume) && snapshot.volume > 0) {
    savedVolume = snapshot.volume;
  }
  const track = playingTrack();
  const cover = $("playing-cover");
  showPlayingCover(cover,track);
  localText($("playing-artist"),track?.artist || "");
  $("local-close").hidden = !snapshot?.title && !snapshot?.message;
  $("panel-queue").hidden = !library;
  syncTransportModes();
  const muteButton = $("local-mute");
  if (muteButton) {
    const vol = Number.isFinite(queueVolume) ? queueVolume : snapshot?.volume;
    const muted = Number.isFinite(vol) && vol <= 0;
    muteButton.disabled = localVolume.disabled;
    setButtonIcon(muteButton, muted ? "mute" : "volume");
    const muteLabel = muted ? "Включить звук" : "Отключить звук";
    muteButton.setAttribute("aria-label", muteLabel);
    muteButton.title = muteLabel;
  }
  const deck = typeof activeDeck !== "undefined" ? activeDeck : queue;
  if (!snapshot?.title) {
    localText($("local-title"),"Ничего не играет");
    localToggle.title = "Воспроизвести";
    localText($("local-status"),"");
    localToggle.disabled = !library || (!queue.items.length && !library.tracks.length && !library.recordings.length);
  } else if (queueRun && !flow && !snapshot.message && ["playing","paused"].includes(snapshot.state)) {
    const source = providers[snapshot.source] || "Файл";
    const mode = deck.shuffle ? "Вперемешку"
      : (typeof libraryPlayback !== "undefined" && deck === libraryPlayback ? "Коллекция" : "Очередь");
    localText($("local-status"),source+" · "+mode+" "+(deck.index+1)+"/"+deck.order.length);
  }
  syncTrackRowsPlayback();
}
function toggleMute() {
  if (localVolume.disabled) return;
  const current = Number.isFinite(queueVolume) ? queueVolume : localPlayback?.volume;
  const value = current > 0 ? 0 : (savedVolume > 0 ? savedVolume : 1);
  if (current > 0) savedVolume = current;
  void controlPlayback("volume", { value });
}
function togglePanel() {
  if (localToggle.disabled) return;
  const deck = typeof activeDeck !== "undefined" ? activeDeck : queue;
  if (!localPlayback?.title) {
    if (queue.items.length) startEntry(queue.current || queue.order[0], new Set(), queue);
    else $("listen-liked").click();
  } else if (localPlayback.finished && deck.current) startEntry(deck.current, new Set(), deck);
  else void controlPlayback("toggle_pause");
}

window.addEventListener("DOMContentLoaded",()=>{
  document.querySelectorAll("[data-icon]").forEach(node=>node.prepend(icon(node.dataset.icon)));
  $("panel-queue").addEventListener("click",()=>$("open-queue").click());
  $("local-mute")?.addEventListener("click",toggleMute);
  $("player-shuffle")?.addEventListener("click",()=>{ if (typeof toggleShuffle === "function") toggleShuffle(); });
  $("player-repeat")?.addEventListener("click",()=>{ if (typeof cycleRepeat === "function") cycleRepeat(); });
  $("nav-connections").addEventListener("click",()=>$("open-connections").click());
  syncTransportModes();
});

let savedVolume = 1;

window.addEventListener("keydown",event=>{
  if (!library || document.querySelector("dialog[open]") || event.defaultPrevented) return;
  if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.code==="KeyK") {
    event.preventDefault();
    $("search").focus();
    $("search").select();
    return;
  }
  if (event.target.closest("button,input,select,textarea,a,[contenteditable]")) return;
  if (event.code==="Space" && !event.ctrlKey && !event.metaKey && !event.altKey && !event.repeat) {
    event.preventDefault();
    togglePanel();
  } else if (event.altKey && !event.ctrlKey && !event.metaKey && event.code==="ArrowLeft" && !$("local-prev").disabled) {
    event.preventDefault();
    void controlPlayback("previous");
  } else if (event.altKey && !event.ctrlKey && !event.metaKey && event.code==="ArrowRight" && !$("local-next").disabled) {
    event.preventDefault();
    void controlPlayback("next");
  } else if (!event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && event.code==="KeyM" && !event.repeat && !localVolume.disabled) {
    event.preventDefault();
    toggleMute();
  } else if (!event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && localPlayback?.title) {
    if ((event.code==="ArrowLeft" || event.code==="ArrowRight") && !localSeek.disabled) {
      event.preventDefault();
      const max = Number(localSeek.max) || 0;
      const base = Number.isFinite(localPlayback.position) ? localPlayback.position : localSeek.valueAsNumber;
      const delta = event.code==="ArrowRight" ? 5 : -5;
      const seconds = Math.max(0, Math.min(max, base + delta));
      void controlPlayback("seek", { seconds });
    }
  }
});
