"use strict";

const queue = new PlaybackQueue();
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
  $("queue-empty").hidden = queue.order.length !== 0;
  $("queue-clear").disabled = queue.order.length === 0;
  if (queue.active && !flow) {
    $("local-prev").disabled = !queue.neighbor(-1);
    $("local-next").disabled = !queue.neighbor(1);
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
      startEntry(entry);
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

function stopQueue() {
  queueRun = null;
  queue.current = null;
  void controlPlayback("close");
}

function clearQueue() {
  if (queue.active && !flow) stopQueue();
  queue.clear();
  if (queueDialog.open) queueDialog.close();
  drawQueue();
}

function startEntry(entry, attempted = new Set()) {
  if (!entry || attempted.has(entry) || choosingAudio || !queue.select(entry)) return;
  stopFlow();
  const position = entry === resumeEntry ? resumePosition : 0;
  resumeEntry = null;
  resumePosition = 0;
  queuePosition = position;
  if (!attempted.size) message("library-message");
  attempted.add(entry);
  const run = queueRun = {entry, attempted, position, lastError:"", sources:entry.sources.filter(t =>
    t.service === "local" || (embeddedProviders.has(t.service) && !guestMode)
  ), pending:false};
  drawQueue();
  trySource(run);
}

function trySource(run) {
  if (run !== queueRun) return;
  const source = run.sources.shift();
  if (!source) {
    const next = queue.neighbor(1);
    if (next && !run.attempted.has(next)) {
      message("library-message","Пропущена недоступная запись «" + run.entry.sources[0].title + "».");
      setTimeout(() => { if (queueRun === run) startEntry(next,run.attempted); }, 0);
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
  if (snapshot.state === "playing" || snapshot.state === "paused") {
    if (Number.isFinite(snapshot.position)) queuePosition = snapshot.position;
    if (Number.isFinite(snapshot.volume)) queueVolume = snapshot.volume;
    checkpointQueue(snapshot.state === "paused");
    if (snapshot.state === "playing" && !run.prefetched && !guestMode
        && embeddedProviders.has("yandex_music") && typeof invoke === "function") {
      run.prefetched = true;
      const upcoming = queue.neighbor(1, true);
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
    queuePosition = 0;
    checkpointQueue(true);
    const next = queue.neighbor(1,true);
    if (!next) return;
    run.pending = true;
    queueMicrotask(() => { if (queueRun === run) startEntry(next); });
  }
}

$("queue-resume").addEventListener("click",()=>{queueDialog.close();startEntry(queue.current);});
$("open-queue").addEventListener("click",()=>{queueDialog.showModal();showQueuePage(Math.floor(queue.index/queuePageSize));});
$("queue-clear").addEventListener("click",clearQueue);
$("queue-shuffle").addEventListener("click",()=>{queue.setShuffle(!queue.shuffle);drawQueue();});
$("queue-repeat").addEventListener("click",()=>{queue.cycleRepeat();drawQueue();});
