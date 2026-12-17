"use strict";

const localSeek = $("local-seek");
const localVolume = $("local-volume");
const localToggle = $("local-toggle");
let localPlayback = null;
let playbackAction = 0;
let playbackRequests = 0;
let pollingPlayback = false;
let choosingAudio = false;
let lastVolumeChangeAt = 0;
let volumeDebounceTimer = null;

function localTime(seconds) {
  const total = Math.floor(seconds);
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
}

function localText(element, text) {
  if (element.textContent !== text) element.textContent = text;
}

function setRangeProgress(input) {
  if (!input) return;
  const min = Number(input.min) || 0;
  const max = Number(input.max) || 1;
  const val = Number(input.value) || 0;
  const pct = max > min ? Math.max(0, Math.min(100, ((val - min) / (max - min)) * 100)) : 0;
  input.style.setProperty("--progress", pct.toFixed(2) + "%");
}

function currentVolume() {
  const raw = flow
    ? flow.volume
    : (Number.isFinite(queueVolume) ? queueVolume : (localPlayback?.volume ?? localVolume.valueAsNumber));
  return Number.isFinite(raw) ? Math.max(0, Math.min(1, raw)) : 1;
}

function renderPlayback(snapshot, error = "") {
  const ignoreSnapshotVolume = Date.now() - lastVolumeChangeAt < 400 || localVolume.matches(":active");
  if (ignoreSnapshotVolume && snapshot && Number.isFinite(snapshot.volume)) {
    snapshot = { ...snapshot, volume: currentVolume() };
  }
  localPlayback = snapshot;
  const notice = error || snapshot?.message || "";
  if (flow) flowEvent(snapshot);
  else queueEvent(snapshot, notice);
  const hasTrack = !!snapshot?.title;
  $("local-player").hidden = !library && !hasTrack && !notice;
  if ($("local-message").textContent !== notice) message("local-message", notice);
  if ($("local-player").hidden) { publishMedia(null); return; }

  const stopped = !hasTrack || snapshot.finished;
  const service = providers[snapshot?.source];
  const waiting = snapshot?.state === "loading" || snapshot?.state === "buffering";
  localText($("local-title"), snapshot?.title || "Локальный плеер");
  localText($("local-status"), flow ? "Поток · " + (service ?? "Подбор") : service
    ? (waiting ? "Загрузка…" : service)
    : stopped ? (hasTrack ? "Очередь завершена" : "") : "Локальный файл");
  const deck = typeof activeDeck !== "undefined" ? activeDeck : queue;
  $("local-prev").disabled = flow ? true : deck.active ? !deck.neighbor(-1) : !snapshot?.has_previous;
  $("local-next").disabled = flow ? false : deck.active ? !deck.neighbor(1) : !snapshot?.has_next;
  localToggle.disabled = !hasTrack || waiting || Boolean(service && stopped);
  const canPlay = stopped || snapshot.paused;
  const toggleLabel = canPlay ? "Воспроизвести" : "Пауза";
  setButtonIcon(localToggle, canPlay ? "play" : "pause");
  localToggle.dataset.state = canPlay ? "paused" : "playing";
  localToggle.setAttribute("aria-label", toggleLabel);
  localToggle.title = toggleLabel;

  const duration = snapshot?.duration;
  const hasDuration = hasTrack && Number.isFinite(duration) && duration > 0;
  const position = snapshot?.position;
  const safePos = hasTrack && Number.isFinite(position) && position > 0 ? position : 0;
  localSeek.disabled = stopped || waiting || !snapshot?.seekable || !hasDuration;
  if (!localSeek.matches(":active")) {
    localSeek.max = hasDuration ? duration : 1;
    localSeek.value = hasDuration ? Math.min(safePos, duration) : 0;
    localText($("local-elapsed"), hasTrack ? localTime(safePos) : "0:00");
    setRangeProgress(localSeek);
  }
  localText($("local-duration"), hasDuration ? localTime(duration) : "0:00");
  if (hasTrack && Number.isFinite(snapshot?.volume) && !ignoreSnapshotVolume) {
    queueVolume = snapshot.volume;
    if (flow) flow.volume = snapshot.volume;
  }
  const targetVol = !ignoreSnapshotVolume && hasTrack && Number.isFinite(snapshot?.volume)
    ? snapshot.volume
    : currentVolume();
  if (!localVolume.matches(":active") && !ignoreSnapshotVolume) {
    localVolume.value = targetVol;
    setRangeProgress(localVolume);
  }
  localVolume.disabled = false;
  updatePanel();
  publishMedia(snapshot);
}

let lastSwitch = Promise.resolve();
async function playProvider(track, command, position = 0) {
  if (choosingAudio) return;
  const action = ++playbackAction;
  playbackRequests++;
  let release;
  const previous = lastSwitch;
  lastSwitch = new Promise(resolve => { release = resolve; });
  renderPlayback(null, "Подключаем источник…");
  try {
    await previous;
    if (action !== playbackAction) return;
    const volume = currentVolume();
    await invoke("playback", { control:{type:"volume", value:volume} });
    if (action !== playbackAction) return;
    const snapshot = await invoke("play_" + command, {
      trackId: track.track_id, title: track.title, position, login: queueOwner?.login
    });
    if (action !== playbackAction) return;
    const desired = currentVolume();
    if (Math.abs(desired - volume) > 0.001) {
      snapshot.volume = desired;
      void invoke("playback", { control: { type: "volume", value: desired } }).catch(() => {});
    }
    renderPlayback(snapshot);
  } catch (error) {
    if (action === playbackAction) renderPlayback({state:"error"}, String(error));
  } finally {
    release();
    playbackRequests--;
  }
}

async function controlPlayback(type, value = {}) {
  if (flow && type === "next") return react("skip");
  if (flow && type === "previous") return;
  const deck = typeof activeDeck !== "undefined" ? activeDeck : queue;
  if (deck.active && (type === "previous" || type === "next")) {
    startEntry(deck.neighbor(type === "next" ? 1 : -1), new Set(), deck);
    return;
  }
  if (type === "volume" && Number.isFinite(value.value)) {
    const clamped = Math.max(0, Math.min(1, value.value));
    lastVolumeChangeAt = Date.now();
    queueVolume = clamped;
    if (flow) flow.volume = clamped;
    if (localPlayback) localPlayback.volume = clamped;
    if (clamped > 0) savedVolume = clamped;
    if (!localVolume.matches(":active")) {
      localVolume.value = clamped;
      setRangeProgress(localVolume);
    }
    if (typeof scheduleQueueSave === "function") scheduleQueueSave();
    if (typeof updatePanel === "function") updatePanel();
    void invoke("playback", { control: { type: "volume", value: clamped } }).catch(() => {});
    return;
  }
  if (type === "close") {
    if (flow) stopFlow();
    else {
      queueRun = null;
      deck.current = null;
    }
    playbackAction++;
    scheduleQueueSave();
  }
  const action = ++playbackAction;
  playbackRequests++;
  try {
    if (type === "close") await lastSwitch;
    if (action !== playbackAction) return;
    const snapshot = await invoke("playback", { control: { type, ...value } });
    if (action === playbackAction) renderPlayback(snapshot);
  } catch (error) {
    if (action === playbackAction) renderPlayback(localPlayback, String(error));
  } finally {
    playbackRequests--;
  }
}

async function refreshPlayback() {
  if (pollingPlayback || choosingAudio || playbackRequests) return;
  pollingPlayback = true;
  const action = playbackAction;
  try {
    const snapshot = await invoke("playback", { control: { type: "status" } });
    if (action === playbackAction) renderPlayback(snapshot);
  } catch (error) {
    if (action === playbackAction) renderPlayback(localPlayback, String(error));
  } finally {
    pollingPlayback = false;
  }
}

for (const button of document.querySelectorAll(".open-audio")) {
  button.addEventListener("click", async () => {
    if (choosingAudio) return;
    if (playbackRequests) return;
    if (!queueOwner) return;
    const owner = queueOwner;
    choosingAudio = true;
    button.disabled = true;
    try {
      const files = await invoke("choose_audio",{login:owner.login});
      if (files.length && owner === queueOwner) {
        const entries = files.map(file => queue.add([file]));
        if (!button.dataset.append) {
          choosingAudio = false;
          startEntry(entries[0]);
        } else drawQueue();
      }
    } catch (error) {
      message("library-message", errors[error] ?? "Не удалось открыть выбранные файлы.");
    } finally {
      choosingAudio = false;
      button.disabled = false;
      button.focus();
    }
  });
}

$("local-prev").addEventListener("click", () => controlPlayback("previous"));
$("local-next").addEventListener("click", () => controlPlayback("next"));
$("local-close").addEventListener("click", () => controlPlayback("close"));
localToggle.addEventListener("click", togglePanel);
localSeek.addEventListener("input", () => {
  localText($("local-elapsed"), localTime(localSeek.valueAsNumber));
  setRangeProgress(localSeek);
});
localSeek.addEventListener("change", () => controlPlayback("seek", { seconds: localSeek.valueAsNumber }));
localVolume.addEventListener("input", () => {
  setRangeProgress(localVolume);
  const clamped = Math.max(0, Math.min(1, localVolume.valueAsNumber));
  if (Number.isFinite(clamped)) {
    lastVolumeChangeAt = Date.now();
    queueVolume = clamped;
    if (flow) flow.volume = clamped;
    if (localPlayback) localPlayback.volume = clamped;
    if (clamped > 0) savedVolume = clamped;
    if (typeof updatePanel === "function") updatePanel();
  }
  clearTimeout(volumeDebounceTimer);
  volumeDebounceTimer = setTimeout(() => {
    volumeDebounceTimer = null;
    void controlPlayback("volume", { value: localVolume.valueAsNumber });
  }, 40);
});
localVolume.addEventListener("change", () => {
  clearTimeout(volumeDebounceTimer);
  volumeDebounceTimer = null;
  void controlPlayback("volume", { value: localVolume.valueAsNumber });
});
window.addEventListener("DOMContentLoaded", () => {
  setRangeProgress(localSeek);
  setRangeProgress(localVolume);
});

async function watchPlayback() {
  try {
    const events = new window.__TAURI__.core.Channel();
    events.onmessage = () => {
      void refreshPlayback();
    };
    await invoke("subscribe_playback", {events});
  } catch {
    // Older clients still have the regular status poll.
  }
  await refreshPlayback();
}
void watchPlayback();
window.addEventListener("focus", () => {
  if (localPlayback?.title) refreshPlayback();
});
setInterval(() => {
  if (localPlayback?.title && !localPlayback.finished && !document.hidden) refreshPlayback();
}, 500);
