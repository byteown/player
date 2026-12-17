"use strict";

const queue = new PlaybackQueue();
const libraryPlayback = new PlaybackQueue();
let activeDeck = queue;
const queueDialog = $("queue-dialog");
let queueRun = null;
const queuePageSize = 100;
let queuePage = 0;
function showQueuePage(page) {
  queuePage = page;
  drawQueue(false);
  queueDialog.scrollTop = 0;
}
$("queue-back").addEventListener("click",()=>showQueuePage(queuePage-1));
$("queue-forward").addEventListener("click",()=>showQueuePage(queuePage+1));

function drawQueue(save = true) {
  $("queue-resume").hidden = !queue.active || Boolean(queueRun);
  if (!$("queue-resume").hidden) $("queue-resume").textContent =
    "Продолжить" + (resumePosition ? " · " + localTime(resumePosition) : "");
  if (save) scheduleQueueSave();
  $("queue-size").textContent = String(queue.order.length);
  $("queue-shuffle").setAttribute("aria-pressed", String(queue.shuffle));
  $("queue-repeat").textContent = {off:"Без повтора", one:"Повтор трека", all:"Повтор очереди"}[queue.repeat];
  if (typeof syncTransportModes === "function") syncTransportModes();
  $("queue-empty").hidden = queue.order.length !== 0;
  $("queue-clear").disabled = queue.order.length === 0;
  if (activeDeck.active && !flow) {
    $("local-prev").disabled = !activeDeck.neighbor(-1);
    $("local-next").disabled = !activeDeck.neighbor(1);
    publishMedia(localPlayback);
  }
  if (!queueDialog.open) return;
  const items = document.createDocumentFragment();
  const length = queue.order.length;
  queuePage = Math.max(0, Math.min(queuePage,Math.ceil(length/queuePageSize)-1));
  const start = queuePage*queuePageSize;
  const end = Math.min(length,start+queuePageSize);
  $("queue-pages").hidden = length <= queuePageSize;
  $("queue-back").disabled = start === 0;
  $("queue-forward").disabled = end === length;
  $("queue-range").textContent = length ? (start+1)+"–"+end+" из "+length : "";
  for (let index=start; index<end; index++) {
    const entry = queue.order[index];
    const li = document.createElement("li");
    const first = entry.sources[0];
    const label = first.title + " · " + (providers[first.service] || "Файл");
    if (entry === queue.current) li.setAttribute("aria-current","true");
    function action(text, title, handler, disabled = false) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "plain";
      btn.textContent = text;
      btn.title = title;
      btn.setAttribute("aria-label", title);
      btn.disabled = disabled;
      btn.addEventListener("click",handler);
      li.append(btn);
    }
    action(label,"Воспроизвести " + label, () => {
      queueDialog.close();
      startEntry(entry, new Set(), queue);
    });
    action("↑","Выше · "+first.title,()=>{queue.move(entry,-1);drawQueue();},index===0);
    action("↓","Ниже · "+first.title,()=>{queue.move(entry,1);drawQueue();},index===queue.order.length-1);
    action("×","Убрать · "+first.title,()=>{
      if (queue.current === entry) stopQueue();
      queue.remove(entry);
      drawQueue();
    });
    items.append(li);
  }
  $("queue-list").replaceChildren(items);
}

function queueSources(row, selected) {
  return [selected,...row.sources.filter(source => source !== selected)];
}
function enqueue(row, selected, next) {
  queue.add(queueSources(row, selected),next);
  drawQueue();
  message("library-message", next ? "Запись добавлена следующей." : "Запись добавлена в очередь.");
}

function syncDeckModes() {
  libraryPlayback.repeat = queue.repeat;
  libraryPlayback.setShuffle(queue.shuffle);
}

function toggleShuffle() {
  const next = !queue.shuffle;
  queue.setShuffle(next);
  libraryPlayback.setShuffle(next);
  drawQueue();
  if (typeof updatePanel === "function") updatePanel();
}

function cycleRepeat() {
  queue.cycleRepeat();
  libraryPlayback.repeat = queue.repeat;
  drawQueue();
  if (typeof updatePanel === "function") updatePanel();
}

function playLibraryTrack(rows, targetRow, selectedTrack) {
  if (!rows?.length || choosingAudio) return;
  const shuffle = queue.shuffle;
  const repeat = queue.repeat;
  libraryPlayback.clear();
  libraryPlayback.repeat = repeat;
  let chosen = null;
  for (const row of rows) {
    const preferred = row === targetRow ? selectedTrack : row.track;
    const entry = libraryPlayback.add(queueSources(row, preferred));
    if (row === targetRow && !chosen) chosen = entry;
  }
  if (!chosen) chosen = libraryPlayback.order[0];
  if (chosen && libraryPlayback.select(chosen) && shuffle) {
    libraryPlayback.setShuffle(true);
  }
  startEntry(chosen, new Set(), libraryPlayback);
}

function stopQueue() {
  queueRun = null;
  activeDeck.current = null;
  void controlPlayback("close");
}

function clearQueue() {
  if (activeDeck === queue && queue.active && !flow) stopQueue();
  queue.clear();
  syncDeckModes();
  if (queueDialog.open) queueDialog.close();
  drawQueue();
}

function resetAllDecks() {
  if (activeDeck.active && !flow) stopQueue();
  libraryPlayback.clear();
  queue.clear();
  activeDeck = queue;
  if (queueDialog.open) queueDialog.close();
  drawQueue();
}

function startEntry(entry, attempted = new Set(), deck = queue) {
  if (!entry || attempted.has(entry) || choosingAudio || !deck.select(entry)) return;
  stopFlow();
  activeDeck = deck;
  const position = deck === queue && entry === resumeEntry ? resumePosition : 0;
  if (deck === queue) {
    resumeEntry = null;
    resumePosition = 0;
    queuePosition = position;
  }
  if (!attempted.size) message("library-message");
  attempted.add(entry);
  const run = queueRun = {deck, entry, attempted, position, lastError:"", sources:entry.sources.filter(t =>
    t.service === "local" || (embeddedProviders.has(t.service) && !guestMode)
  ), pending:false};
  drawQueue();
  trySource(run);
}

function trySource(run) {
  if (run !== queueRun) return;
  const deck = run.deck || queue;
  const source = run.sources.shift();
  if (!source) {
    const next = deck.neighbor(1);
    if (next && !run.attempted.has(next)) {
      message("library-message","Пропущена недоступная запись «" + run.entry.sources[0].title + "».");
      setTimeout(() => { if (queueRun === run) startEntry(next, run.attempted, deck); }, 0);
    } else {
      const reason = run.lastError;
      stopQueue();
      message("library-message", reason || "Нет доступных источников. Проверь подключения и выбери другую запись.");
    }
    return;
  }
  run.pending = false;
  run.source = source;
  void playProvider(source, source.service === "local" ? "local" : providerCommands[source.service],run.position);
}

function queueEvent(snapshot, notice = "") {
  const run = queueRun;
  if (!run || run.pending || !snapshot) return;
  const deck = run.deck || queue;
  if (snapshot.state === "playing" || snapshot.state === "paused") {
    if (deck === queue) {
      if (Number.isFinite(snapshot.position)) queuePosition = snapshot.position;
      if (Number.isFinite(snapshot.volume)) queueVolume = snapshot.volume;
      checkpointQueue(snapshot.state === "paused");
    } else if (Number.isFinite(snapshot.volume)) {
      queueVolume = snapshot.volume;
    }
    if (snapshot.state === "playing" && !run.prefetched && !guestMode
        && embeddedProviders.has("yandex_music") && typeof invoke === "function") {
      run.prefetched = true;
      const upcoming = deck.neighbor(1, true);
      const nextYandex = upcoming?.sources?.find(t => t.service === "yandex_music");
      if (nextYandex) {
        void invoke("prefetch_yandex", { trackId: nextYandex.track_id }).catch(() => {});
      }
    }
  }
  if (snapshot.state === "error") {
    if (notice) run.lastError = notice;
    run.pending = true;
    queueMicrotask(() => trySource(run));
  } else if (snapshot.state === "finished") {
    if (deck === queue) {
      queuePosition = 0;
      checkpointQueue(true);
    }
    const next = deck.neighbor(1,true);
    if (!next) return;
    run.pending = true;
    queueMicrotask(() => { if (queueRun === run) startEntry(next, new Set(), deck); });
  }
}

$("queue-resume").addEventListener("click",()=>{queueDialog.close();startEntry(queue.current, new Set(), queue);});
$("open-queue").addEventListener("click",()=>{queueDialog.showModal();showQueuePage(Math.floor(queue.index/queuePageSize));});
$("queue-clear").addEventListener("click",clearQueue);
$("queue-shuffle").addEventListener("click",toggleShuffle);
$("queue-repeat").addEventListener("click",cycleRepeat);
